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

use crate::discard;
use crate::state::{AppState, EngineSlot};

/// How long a transcription job will wait for the engine loader before
/// giving up (the row stays reconcilable — it is retried next launch).
const ENGINE_WAIT: Duration = Duration::from_secs(180);

// ── delivery routing (pure, unit-tested — VERIFY §4) ───────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Paste at the cursor of the app the user dictated in.
    Insert,
    /// Open the review window (long / suspect / forced).
    Review,
    /// Leave on the clipboard with a notice (app switched mid-transcription).
    Clipboard,
}

/// The delivery decision, isolated from I/O. `threshold_secs <= 0` means
/// "always review".
#[allow(clippy::too_many_arguments)]
pub fn decide_route(
    chunk_gaps: u32,
    faulted: bool,
    flagged: bool,
    force_review: bool,
    duration_secs: f64,
    threshold_secs: f64,
    app_switched: bool,
) -> Route {
    if force_review
        || chunk_gaps > 0
        || faulted
        || flagged
        || threshold_secs <= 0.0
        || duration_secs > threshold_secs
    {
        return Route::Review;
    }
    if app_switched {
        return Route::Clipboard;
    }
    Route::Insert
}

#[cfg(test)]
mod route_tests {
    use super::{decide_route, Route};

    #[test]
    fn short_clean_dictation_inserts() {
        assert_eq!(decide_route(0, false, false, false, 8.0, 45.0, false), Route::Insert);
    }

    #[test]
    fn long_recordings_review() {
        assert_eq!(decide_route(0, false, false, false, 46.0, 45.0, false), Route::Review);
    }

    #[test]
    fn threshold_boundary_inserts() {
        assert_eq!(decide_route(0, false, false, false, 45.0, 45.0, false), Route::Insert);
    }

    #[test]
    fn suspect_text_never_auto_inserts() {
        // DECISIONS #11: flagged, faulted, or gapped transcripts get eyes.
        assert_eq!(decide_route(0, false, true, false, 5.0, 45.0, false), Route::Review);
        assert_eq!(decide_route(0, true, false, false, 5.0, 45.0, false), Route::Review);
        assert_eq!(decide_route(1, false, false, false, 5.0, 45.0, false), Route::Review);
    }

    #[test]
    fn modifier_forces_review_even_when_short_and_clean() {
        assert_eq!(decide_route(0, false, false, true, 3.0, 45.0, false), Route::Review);
    }

    #[test]
    fn always_review_threshold() {
        assert_eq!(decide_route(0, false, false, false, 1.0, 0.0, false), Route::Review);
    }

    #[test]
    fn app_switch_goes_to_clipboard_not_wrong_app() {
        assert_eq!(decide_route(0, false, false, false, 8.0, 45.0, true), Route::Clipboard);
    }

    #[test]
    fn review_outranks_app_switch() {
        // A long recording that also saw an app switch still opens review.
        assert_eq!(decide_route(0, false, false, false, 90.0, 45.0, true), Route::Review);
    }
}

// ── HUD ────────────────────────────────────────────────────────────────────

/// Show the HUD pill bottom-center of the monitor with the cursor.
pub fn hud_show(app: &AppHandle) {
    let Some(w) = app.get_webview_window("hud") else {
        return;
    };
    // Follow the user: place the pill on the monitor holding the CURSOR
    // (multi-display setups dictate where they're looking, not where the
    // hidden window happens to live). Fall back to the window's monitor.
    let monitor = app
        .cursor_position()
        .ok()
        .and_then(|pos| {
            w.available_monitors().ok()?.into_iter().find(|m| {
                let mp = m.position();
                let ms = m.size();
                pos.x >= mp.x as f64
                    && pos.x < (mp.x + ms.width as i32) as f64
                    && pos.y >= mp.y as f64
                    && pos.y < (mp.y + ms.height as i32) as f64
            })
        })
        .or_else(|| w.current_monitor().ok().flatten());
    if let Some(monitor) = monitor {
        // monitor.size()/position() are PHYSICAL px; the window's configured
        // 360×84 is logical — scale before mixing (Retina = 2x on the M3).
        let scale = monitor.scale_factor();
        let size = monitor.size();
        let pos = monitor.position();
        let (ww, wh) = (360.0 * scale, 84.0 * scale);
        let x = pos.x as f64 + (size.width as f64 - ww) / 2.0;
        let y = pos.y as f64 + size.height as f64 - wh - 78.0 * scale; // ~12pt above dock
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
/// ones open the review window. `0` = always review.
const DEFAULT_INSERT_THRESHOLD_SECS: f64 = 45.0;

// ── commands (frontend) ────────────────────────────────────────────────────

#[tauri::command]
pub fn cmd_start(app: AppHandle) {
    start_recording(app);
}

#[tauri::command]
pub fn cmd_stop(app: AppHandle) {
    stop_and_process(app, false);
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
            *state.take_started_at.lock().unwrap() = Some(Instant::now());
            *state.paused_since.lock().unwrap() = None;
            *state.discard_armed_at.lock().unwrap() = None;
            *slot = Some(recorder);
            drop(slot);
            sync_recording_controls(&app);
            state
                .hud_fault
                .store(false, std::sync::atomic::Ordering::SeqCst);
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
            let watched_id = recording_id.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_millis(500));
                let state = watch.state::<AppState>();
                // This watchdog belongs to one take; after a restart a newer
                // take has its own.
                let finished = match state.recorder.lock().unwrap().as_ref() {
                    Some(r) if r.recording_id() == watched_id => r.is_finished(),
                    Some(_) => return,
                    None => true,
                };
                if finished {
                    if state.is_recording() {
                        stop_and_process(watch.clone(), false);
                    }
                    return;
                }
                // A take left paused must not hold the microphone open
                // indefinitely: finish it with what was captured. Forced to
                // review — text must not be pasted, unprompted, into
                // whatever app happens to be in front five minutes later.
                let paused_too_long = state
                    .paused_since
                    .lock()
                    .unwrap()
                    .is_some_and(|t| t.elapsed() >= MAX_PAUSE);
                if paused_too_long {
                    let _ = watch.emit("ov://notice", "Paused for 5 minutes — recording saved");
                    stop_and_process(watch.clone(), true);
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

// ── while-recording controls: discard and restart ──────────────────────────

/// Shortcuts that exist only while a take is being captured, so they are
/// never taken from other apps the rest of the time. Esc is registered both
/// bare and with ⌥ because ⌥ is physically down during hold-to-talk.
pub const DISCARD_KEYS: [&str; 2] = ["Escape", "alt+Escape"];
pub const RESTART_KEY: &str = "alt+Backspace";
pub const PAUSE_KEY: &str = "alt+KeyP";
/// A paused take is finished automatically after this long.
const MAX_PAUSE: Duration = Duration::from_secs(5 * 60);

/// Pause or resume the live take (⌥P). While paused nothing is recorded;
/// stopping finishes the take with what was captured.
pub fn toggle_pause(app: AppHandle) {
    let state = app.state::<AppState>();
    let slot = state.recorder.lock().unwrap();
    let Some(recorder) = slot.as_ref() else {
        return;
    };
    let now_paused = !recorder.is_paused();
    recorder.set_paused(now_paused);
    *state.paused_since.lock().unwrap() = now_paused.then(Instant::now);
    drop(slot);
    let _ = app.emit("ov://paused", now_paused);
}

/// Bring the OS registration of the while-recording shortcuts in line with
/// whether a take is live. Runs off-thread (registration hops to the main
/// thread, and callers include the shortcut handler itself) and reads the
/// live state under a lock, so overlapping calls settle on the right answer
/// in any order.
pub fn sync_recording_controls(app: &AppHandle) {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let app = app.clone();
    std::thread::spawn(move || {
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };
        let mut registered = state.controls_registered.lock().unwrap();
        let want = state.is_recording();
        if want == *registered {
            return;
        }
        let shortcuts = app.global_shortcut();
        for key in DISCARD_KEYS.iter().copied().chain([RESTART_KEY, PAUSE_KEY]) {
            // Best-effort per key: one that another app already owns must
            // not cost the others.
            let _ = if want {
                shortcuts.register(key)
            } else {
                shortcuts.unregister(key)
            };
        }
        *registered = want;
    });
}

/// Throw the live take away (Esc), or throw it away and begin a fresh one
/// (⌥⌫). Nothing is transcribed or inserted. The audio stays on disk and
/// the take stays recoverable for `discard::GRACE_MS` — see `discard`.
pub fn discard_recording(app: AppHandle, restart: bool) {
    let state = app.state::<AppState>();
    let Some(recorded) = state.take_started_at.lock().unwrap().map(|t| t.elapsed()) else {
        return;
    };
    {
        let mut armed = state.discard_armed_at.lock().unwrap();
        match discard::decide_press(recorded, armed.map(|t| t.elapsed())) {
            discard::Press::Discard => *armed = None,
            discard::Press::Ignore => return,
            discard::Press::AskAgain => {
                *armed = Some(Instant::now());
                let mins = (recorded.as_secs() / 60).max(1);
                let _ = app.emit(
                    "ov://notice",
                    format!("Press again to discard this {mins} min recording"),
                );
                return;
            }
        }
    }
    let Some(recorder) = state.recorder.lock().unwrap().take() else {
        return;
    };
    // A restart keeps the original keypress time: in hold-to-talk the key is
    // still down, and its release must stop the new take.
    let held_since = state.pressed_at.lock().unwrap().take();
    let key_was_down = state.hotkey_down.load(std::sync::atomic::Ordering::SeqCst);
    *state.take_started_at.lock().unwrap() = None;
    *state.paused_since.lock().unwrap() = None;
    let seq = state
        .hud_discard_seq
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        + 1;
    if !restart {
        sync_recording_controls(&app);
        let _ = app.emit("ov://state", "discarded");
        // The pill carries an Undo button for a few seconds.
        if let Some(w) = app.get_webview_window("hud") {
            let _ = w.set_ignore_cursor_events(false);
        }
    }

    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        match recorder.stop() {
            Ok(summary) => {
                {
                    let store = state.store.lock().unwrap();
                    // `Done` with no transcript: launch reconciliation only
                    // picks up non-terminal rows, so a discarded take is
                    // never transcribed behind the user's back.
                    let _ = store.finish_recording(
                        &state.account_id,
                        &summary.recording_id,
                        ov_store::Store::now_ms(),
                        summary.duration_secs,
                        summary.faulted,
                        RecordingStatus::Done,
                    );
                    let _ = discard::mark(
                        &store,
                        &state.account_id,
                        &summary.recording_id,
                        ov_store::Store::now_ms(),
                    );
                }
                let _ = app.emit(
                    "ov://discarded",
                    serde_json::json!({ "recording_id": summary.recording_id }),
                );
            }
            Err(e) => {
                let _ = app.emit("ov://notice", format!("Stop failed ({e}) — audio is on disk"));
            }
        }
        let _ = app.emit("ov://history-changed", ());
        purge_expired_discards(&app);

        if restart {
            // Sequential on purpose: the old capture is fully closed before
            // the microphone is opened again.
            start_recording(app.clone());
            // Settle the shortcuts whatever happened: if the new take could
            // not start, Esc and friends must be handed back to other apps.
            sync_recording_controls(&app);
            if state.is_recording() {
                if let Some(held_since) = held_since {
                    *state.pressed_at.lock().unwrap() = Some(held_since);
                }
                // Hold-to-talk, and the key came up while the old take was
                // closing: that release found nothing to stop, so honour it
                // now rather than record with nobody holding the key.
                let released_meanwhile = key_was_down
                    && !state.hotkey_down.load(std::sync::atomic::Ordering::SeqCst);
                if released_meanwhile {
                    stop_and_process(app.clone(), false);
                }
            } else {
                let _ = app.emit("ov://state", "idle");
                hud_hide(&app);
            }
            return;
        }

        std::thread::sleep(Duration::from_secs(5));
        let state = app.state::<AppState>();
        let superseded =
            state.hud_discard_seq.load(std::sync::atomic::Ordering::SeqCst) != seq;
        if !superseded
            && !state.is_recording()
            && !state.hud_fault.load(std::sync::atomic::Ordering::SeqCst)
        {
            if let Some(w) = app.get_webview_window("hud") {
                let _ = w.set_ignore_cursor_events(true);
            }
            hud_hide(&app);
        }
    });
}

/// Bring a discarded take back: transcribe it and open it in review. Never
/// inserts — the cursor has moved on since the take was thrown away.
pub fn recover_discarded(app: AppHandle, recording_id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let rec = {
        let store = state.store.lock().unwrap();
        let rec = store
            .get_recording(&state.account_id, &recording_id)
            .map_err(|e| e.to_string())?;
        if !discard::unmark(&store, &state.account_id, &recording_id).map_err(|e| e.to_string())? {
            return Err("that recording isn't discarded".into());
        }
        store
            .set_recording_status(&state.account_id, &recording_id, RecordingStatus::Transcribing)
            .map_err(|e| e.to_string())?;
        rec
    };
    // Supersede the pending "hide the pill" timer of the discard.
    state
        .hud_discard_seq
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if let Some(w) = app.get_webview_window("hud") {
        let _ = w.set_ignore_cursor_events(true);
    }
    // The pill belongs to a live take if there is one.
    if !state.is_recording() {
        let _ = app.emit("ov://state", "transcribing");
    }
    let _ = app.emit("ov://history-changed", ());
    std::thread::spawn(move || {
        process_session(&app, &rec.id, rec.duration_secs, None, rec.faulted, true, true);
        if !app.state::<AppState>().is_recording() {
            let _ = app.emit("ov://state", "idle");
        }
        let _ = app.emit("ov://history-changed", ());
        std::thread::sleep(Duration::from_millis(1400));
        let state = app.state::<AppState>();
        if !state.is_recording() && !state.hud_fault.load(std::sync::atomic::Ordering::SeqCst) {
            hud_hide(&app);
        }
    });
    Ok(())
}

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

pub fn stop_and_process(app: AppHandle, force_review: bool) {
    let state = app.state::<AppState>();
    let Some(recorder) = state.recorder.lock().unwrap().take() else {
        return;
    };
    *state.pressed_at.lock().unwrap() = None;
    *state.take_started_at.lock().unwrap() = None;
    *state.paused_since.lock().unwrap() = None;
    sync_recording_controls(&app);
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
            force_review,
            true,
        );
        let _ = app.emit("ov://state", "idle");
        // Leave the pill up briefly so its final state is readable, then
        // fade — UNLESS it is showing the error state, which stays up until
        // the user retries or starts a new recording (the design's error
        // surface must be actionable, not a 1.4s flash).
        std::thread::sleep(Duration::from_millis(1400));
        let state = app.state::<AppState>();
        if !state.is_recording() && !state.hud_fault.load(std::sync::atomic::Ordering::SeqCst) {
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
#[allow(clippy::too_many_arguments)]
pub fn process_session(
    app: &AppHandle,
    recording_id: &str,
    duration_secs: f64,
    target: Option<FrontmostApp>,
    faulted: bool,
    force_review: bool,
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
    let mut result = match with_engine(&state, |engine| engine.transcribe(&pcm, &dictionary)) {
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

    // Vocabulary corrections learned from the user's own edits, applied
    // before anything downstream sees the text (delivery, polish, storage).
    // Only auto-applicable rules fire — see ov_asr::vocab for the safety rule.
    let corrections: Vec<ov_asr::MinedRule> = {
        let store = state.store.lock().unwrap();
        store
            .list_corrections(&state.account_id, Some(ov_store::CorrectionStatus::Approved))
            .unwrap_or_default()
            .into_iter()
            .map(|c| ov_asr::MinedRule {
                heard: c.heard,
                meant: c.meant,
            })
            .collect()
    };
    let corrections_applied = if corrections.is_empty() {
        0
    } else {
        let (fixed, n) = ov_asr::apply_corrections(&result.text, &corrections);
        result.text = fixed;
        n
    };

    // Store transcript + title. Chunk gaps mark the recording Failed even
    // though a (partial) transcript exists — visible in history, and the
    // stored transcript keeps reconciliation from retrying a corrupt chunk
    // forever.
    let transcript_row = {
        let store = state.store.lock().unwrap();
        let segments = serde_json::to_string(
            &result
                .segments
                .iter()
                .map(|s| serde_json::json!({"start_s": s.start_s, "end_s": s.end_s, "text": s.text}))
                .collect::<Vec<_>>(),
        )
        .ok();
        let row = store
            .insert_transcript(
                &state.account_id,
                recording_id,
                result.engine,
                &result.text,
                segments.as_deref(),
            )
            .ok();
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
        row
    };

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
            "corrections_applied": corrections_applied,
        }),
    );
    let _ = app.emit("ov://history-changed", ());

    // Route FIRST (VERIFY §4: the review window opens ≤1s after transcription
    // — it must never wait on a polish). Polish placement per route:
    //   Review / no-deliver → background (result lands via history-changed)
    //   Insert / Clipboard  → synchronous with a SHORT deadline (a cold model
    //                         must never stall an insert; timeout ⇒ raw ships
    //                         and the full polish retries in the background)
    // The Title action always runs in the background — nobody waits on
    // metadata. All of this keeps DECISIONS #10: raw always ships.
    let transcript_id = transcript_row.as_ref().map(|t| t.id.clone());
    if deliver && result.text.trim().is_empty() {
        // Otherwise the pill just says "Saved" and nothing appears anywhere.
        let _ = app.emit("ov://notice", "Didn't catch any speech — nothing to insert");
    }
    let route = if !deliver || result.text.is_empty() {
        None
    } else {
        let now_front = frontmost_app();
        let app_switched = matches!(
            (&target, &now_front),
            (Some(t), Some(f)) if t.bundle_id != f.bundle_id
        );
        Some((
            decide_route(
                chunk_gaps,
                faulted,
                flagged,
                force_review,
                duration_secs,
                insert_threshold(&state),
                app_switched,
            ),
            now_front,
        ))
    };

    match route {
        None | Some((Route::Review, _)) => {
            if let Some((Route::Review, _)) = route {
                open_review(app, recording_id, target);
            }
            polish_in_background(app, recording_id, transcript_id, result.text.clone(), dictionary);
        }
        Some((route, now_front)) => {
            // Insert/Clipboard: one short-deadline polish attempt inline.
            // The fallback (polish off, slow, or held back) is the stored
            // transcript minus hesitation sounds and stutters — the stored
            // transcript itself is never rewritten.
            let mut delivery_text = ov_asr::strip_disfluencies(&result.text);
            let mut retry_in_background = false;
            if polish_enabled(&state) && state.polish.available() {
                let _ = app.emit("ov://state", "polishing");
                match ov_polish::polish_with_deadline(
                    &state.polish,
                    &result.text,
                    &dictionary,
                    Some(DELIVERY_POLISH_DEADLINE_SECS),
                ) {
                    Ok(outcome) => {
                        store_polish(&state, &transcript_id, &outcome);
                        if outcome.issues.is_empty() {
                            delivery_text = outcome.text;
                        } else {
                            let _ = app.emit(
                                "ov://notice",
                                format!(
                                    "Polish held back ({}) — raw transcript used",
                                    friendly_issues(&outcome.issues)
                                ),
                            );
                        }
                    }
                    Err(_) => {
                        // Cold model / hiccup: raw ships now, polish lands in
                        // history shortly.
                        retry_in_background = true;
                    }
                }
            }
            match route {
                Route::Clipboard => {
                    let switched_to = now_front.map(|f| f.name).unwrap_or_default();
                    clipboard_only(
                        app,
                        &delivery_text,
                        &format!("you switched to {switched_to} — text on your clipboard"),
                    );
                }
                Route::Insert => {
                    match insert_text(&delivery_text, InsertMethod::PasteRestore).or_else(|e| {
                        match e {
                            // Paste path failed outright — try typing.
                            MacError::Insert(_) => {
                                insert_text(&delivery_text, InsertMethod::UnicodeTyping)
                            }
                            other => Err(other),
                        }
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
                            clipboard_only(
                                app,
                                &delivery_text,
                                "secure field — text on your clipboard",
                            );
                        }
                        Err(MacError::NotTrusted) => {
                            clipboard_only(
                                app,
                                &delivery_text,
                                "grant Accessibility to insert directly — text on your clipboard",
                            );
                        }
                        Err(e) => {
                            clipboard_only(
                                app,
                                &delivery_text,
                                &format!("insert failed ({e}) — on your clipboard"),
                            );
                        }
                    }
                }
                Route::Review => unreachable!("handled above"),
            }
            if retry_in_background {
                polish_in_background(
                    app,
                    recording_id,
                    transcript_id,
                    result.text.clone(),
                    dictionary,
                );
            } else {
                title_in_background(app, recording_id, delivery_text);
            }
        }
    }
}

/// Delivery-path polish deadline: warm ≈1.5s fits easily; a cold model blows
/// it and degrades to raw + background retry instead of stalling the insert.
const DELIVERY_POLISH_DEADLINE_SECS: u64 = 10;

/// Visible to ui.rs (ui_repolish) without widening store_polish itself.
pub fn store_polish_public(
    state: &AppState,
    transcript_id: &Option<String>,
    outcome: &ov_polish::PolishOutcome,
) {
    store_polish(state, transcript_id, outcome)
}

fn store_polish(
    state: &AppState,
    transcript_id: &Option<String>,
    outcome: &ov_polish::PolishOutcome,
) {
    // If the transcript row failed to insert there is nothing to attach the
    // polish to; it is dropped (the raw delivery already happened).
    let Some(tid) = transcript_id else { return };
    let issues = if outcome.issues.is_empty() {
        None
    } else {
        Some(friendly_issues(&outcome.issues))
    };
    let store = state.store.lock().unwrap();
    let _ = store.insert_polish(
        &state.account_id,
        tid,
        outcome.prompt_version,
        &outcome.model,
        &outcome.text,
        issues.as_deref(),
        Some(outcome.latency_ms),
    );
}

fn friendly_issues(issues: &[ov_polish::PolishIssue]) -> String {
    use ov_polish::PolishIssue as I;
    issues
        .iter()
        .map(|i| match i {
            I::MarkdownLeak => "leaked formatting",
            I::TruncatedMidSentence => "looked cut off",
            I::FirstPersonLost => "lost your voice",
            I::LengthOutOfBounds => "length looked wrong",
            I::AssistantLeak => "answered instead of polishing",
            I::ContentDiverged => "didn't match what you said",
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Full-deadline polish off the delivery path; stores the row (with any gate
/// verdict) and refreshes history. Then chains the title.
fn polish_in_background(
    app: &AppHandle,
    recording_id: &str,
    transcript_id: Option<String>,
    raw: String,
    dictionary: Vec<String>,
) {
    let app = app.clone();
    let recording_id = recording_id.to_string();
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let mut best_text = raw.clone();
        if polish_enabled(&state) && state.polish.available() {
            // Progress events drive the review pane's "Polishing…" chip.
            let _ = app.emit(
                "ov://polish",
                serde_json::json!({ "recording_id": recording_id, "state": "start" }),
            );
            // A held-back polish gets one more attempt: off the delivery path
            // there is time, and the model's second pass often clears the gate.
            let attempt = ov_polish::polish(&state.polish, &raw, &dictionary).map(|first| {
                if first.issues.is_empty() {
                    return first;
                }
                match ov_polish::polish(&state.polish, &raw, &dictionary) {
                    Ok(second) if second.issues.is_empty() => second,
                    _ => first,
                }
            });
            let outcome_state = match attempt {
                Ok(outcome) => {
                    if outcome.issues.is_empty() {
                        best_text = outcome.text.clone();
                    }
                    store_polish(&state, &transcript_id, &outcome);
                    let _ = app.emit("ov://history-changed", ());
                    "done"
                }
                Err(_) => "failed",
            };
            let _ = app.emit(
                "ov://polish",
                serde_json::json!({ "recording_id": recording_id, "state": outcome_state }),
            );
        }
        run_title(&app, &recording_id, &best_text);
    });
}

/// Title generation, always off the delivery path (nobody waits on metadata).
fn title_in_background(app: &AppHandle, recording_id: &str, text: String) {
    let app = app.clone();
    let recording_id = recording_id.to_string();
    std::thread::spawn(move || {
        run_title(&app, &recording_id, &text);
    });
}

fn run_title(app: &AppHandle, recording_id: &str, text: &str) {
    let state = app.state::<AppState>();
    if !polish_enabled(&state) || !state.polish.available() {
        return;
    }
    if let Ok(title) = ov_polish::run_action(&state.polish, ov_polish::Action::Title, text) {
        let clean = title.lines().next().unwrap_or_default().trim().to_string();
        if !clean.is_empty() && clean.split_whitespace().count() <= 12 {
            let store = state.store.lock().unwrap();
            let _ = store.set_recording_title(&state.account_id, recording_id, &clean);
            drop(store);
            let _ = app.emit("ov://history-changed", ());
        }
    }
}


pub(crate) fn polish_enabled(state: &AppState) -> bool {
    state
        .store
        .lock()
        .unwrap()
        .get_setting(&state.account_id, "polish_enabled")
        .ok()
        .flatten()
        .map(|v| v != "false")
        .unwrap_or(true)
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
    // needs clicks, so lift the click-through while it shows, and pin the
    // HUD open (hud_fault) until the user retries or records again.
    state
        .hud_fault
        .store(true, std::sync::atomic::Ordering::SeqCst);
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
