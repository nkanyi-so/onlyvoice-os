//! A take from keypress to stop: start, the while-recording controls
//! (pause, discard, restart), and stop.

use std::time::{Duration, Instant};

use ov_audio::source::cpal_source::CpalSource;
use ov_audio::{AudioSource, Recorder, RecorderConfig, RecorderEvent};
use ov_mac::frontmost_app;
use ov_store::RecordingStatus;
use tauri::{AppHandle, Emitter, Manager};

use super::delivery::process_session;
use super::housekeeping::{finish_or_register, purge_expired_discards};
use super::{hud_hide, hud_show};
use crate::discard;
use crate::rewrite::Level;
use crate::state::AppState;
use crate::sync::LockExt;

// ── recording lifecycle ────────────────────────────────────────────────────

/// Start a take. `shifted` says whether ⇧ was held with the hotkey, which
/// asks for the other level for this one take; every other way of starting
/// passes false.
pub fn start_recording(app: AppHandle, shifted: bool) {
    let state = app.state::<AppState>();
    let mut slot = state.recorder.lock_safe();
    if slot.is_some() {
        return;
    }
    let config = RecorderConfig::new(state.recordings_dir.clone(), state.account_id.clone());
    let factory: ov_audio::recorder::SourceFactory =
        Box::new(|| Ok(Box::new(CpalSource::default_input()?) as Box<dyn AudioSource>));
    match Recorder::start(config, factory) {
        Ok((recorder, events)) => {
            let recording_id = recorder.recording_id().to_string();
            // Claimed before the row exists and released only after the row
            // is finished, so launch reconciliation never mistakes this
            // take for one a crash left behind.
            state.claim(&recording_id);
            let session_dir = state.recordings_dir.join(&recording_id);
            {
                let store = state.store.lock_safe();
                let _ = store.insert_recording(
                    &recording_id,
                    &state.account_id,
                    &session_dir.to_string_lossy(),
                    ov_store::Store::now_ms(),
                    None,
                );
            }
            *state.pressed_at.lock_safe() = Some(Instant::now());
            *state.take_started_at.lock_safe() = Some(Instant::now());
            *state.paused_since.lock_safe() = None;
            *state.discard_armed_at.lock_safe() = None;
            // Set on every start, and before the take can be stopped, so an
            // earlier ⇧ can never carry over.
            state.take_rewrite.begin(shifted);
            *slot = Some(recorder);
            drop(slot);
            sync_recording_controls(&app);
            state
                .hud_fault
                .store(false, std::sync::atomic::Ordering::SeqCst);
            let _ = app.emit("ov://state", "recording");
            // The pill shows the level while recording. For a Rewrite it
            // also says that this take's text will leave the Mac.
            let _ = app.emit("ov://take-level", take_level(&state, shifted).as_str());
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
                            let _ = fwd.emit("ov://notice", format!("Audio saved — {message}"));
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
                let finished = match state.recorder.lock_safe().as_ref() {
                    Some(r) if r.recording_id() == watched_id => r.is_finished(),
                    Some(_) => return,
                    None => true,
                };
                if finished {
                    if state.is_recording() {
                        stop_and_process(watch.clone(), Stop::Normal);
                    }
                    return;
                }
                // A take left paused must not hold the microphone open
                // indefinitely: finish it with what was captured. Forced to
                // review — text must not be pasted, unprompted, into
                // whatever app happens to be in front five minutes later.
                let paused_too_long = state
                    .paused_since
                    .lock_safe()
                    .is_some_and(|t| t.elapsed() >= MAX_PAUSE);
                if paused_too_long {
                    let _ = watch.emit("ov://notice", "Paused for 5 minutes — recording saved");
                    stop_and_process(watch.clone(), Stop::Fault);
                    return;
                }
            });
        }
        Err(e) => {
            state.take_rewrite.abandon();
            let _ = app.emit("ov://notice", format!("Can't record: {e}"));
        }
    }
}

/// Synchronous stop for app exit: audio is finalized on disk BEFORE this
/// returns; transcription is deliberately skipped (the row stays at
/// Transcribing and launch reconciliation picks it up next time).
pub fn stop_for_quit(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Some(recorder) = state.recorder.lock_safe().take() else {
        return;
    };
    if let Ok(summary) = recorder.stop() {
        let store = state.store.lock_safe();
        finish_or_register(
            &store,
            &state.account_id,
            &summary,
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
    let slot = state.recorder.lock_safe();
    let Some(recorder) = slot.as_ref() else {
        return;
    };
    let now_paused = !recorder.is_paused();
    recorder.set_paused(now_paused);
    *state.paused_since.lock_safe() = now_paused.then(Instant::now);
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
        let mut registered = state.controls_registered.lock_safe();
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
    let Some(recorded) = state.take_started_at.lock_safe().map(|t| t.elapsed()) else {
        return;
    };
    {
        let mut armed = state.discard_armed_at.lock_safe();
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
    let Some(recorder) = state.recorder.lock_safe().take() else {
        return;
    };
    // A restart keeps the original keypress time: in hold-to-talk the key is
    // still down, and its release must stop the new take.
    let held_since = state.pressed_at.lock_safe().take();
    // Cleared whatever happens next. A discard ends the request; a restart
    // hands it to the take that replaces this one.
    let restart_as_rewrite = state.take_rewrite.finish() && restart;
    let key_was_down = state.hotkey_down.load(std::sync::atomic::Ordering::SeqCst);
    *state.take_started_at.lock_safe() = None;
    *state.paused_since.lock_safe() = None;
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
        let stopping_id = recorder.recording_id().to_string();
        match recorder.stop() {
            Ok(summary) => {
                {
                    let store = state.store.lock_safe();
                    // `Done` with no transcript: launch reconciliation only
                    // picks up non-terminal rows, so a discarded take is
                    // never transcribed behind the user's back.
                    finish_or_register(&store, &state.account_id, &summary, RecordingStatus::Done);
                    let _ = discard::mark(
                        &store,
                        &state.account_id,
                        &summary.recording_id,
                        ov_store::Store::now_ms(),
                    );
                }
                state.release(&summary.recording_id);
                let _ = app.emit(
                    "ov://discarded",
                    serde_json::json!({ "recording_id": summary.recording_id }),
                );
            }
            Err(e) => {
                // The row stays `recording`; the next launch picks it up.
                state.release(&stopping_id);
                let _ = app.emit(
                    "ov://notice",
                    format!("Stop failed ({e}) — audio is on disk"),
                );
            }
        }
        let _ = app.emit("ov://history-changed", ());
        purge_expired_discards(&app);

        if restart {
            // Sequential on purpose: the old capture is fully closed before
            // the microphone is opened again.
            // Starting over is the same take again, so it keeps its level.
            start_recording(app.clone(), restart_as_rewrite);
            // Settle the shortcuts whatever happened: if the new take could
            // not start, Esc and friends must be handed back to other apps.
            sync_recording_controls(&app);
            if state.is_recording() {
                if let Some(held_since) = held_since {
                    *state.pressed_at.lock_safe() = Some(held_since);
                }
                // Hold-to-talk, and the key came up while the old take was
                // closing: that release found nothing to stop, so honour it
                // now rather than record with nobody holding the key.
                let released_meanwhile =
                    key_was_down && !state.hotkey_down.load(std::sync::atomic::Ordering::SeqCst);
                if released_meanwhile {
                    stop_and_process(app.clone(), Stop::Normal);
                }
            } else {
                let _ = app.emit("ov://state", "idle");
                hud_hide(&app);
            }
            return;
        }

        std::thread::sleep(Duration::from_secs(5));
        let state = app.state::<AppState>();
        let superseded = state
            .hud_discard_seq
            .load(std::sync::atomic::Ordering::SeqCst)
            != seq;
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
        let store = state.store.lock_safe();
        let rec = store
            .get_recording(&state.account_id, &recording_id)
            .map_err(|e| e.to_string())?;
        if !discard::unmark(&store, &state.account_id, &recording_id).map_err(|e| e.to_string())? {
            return Err("that recording isn't discarded".into());
        }
        store
            .set_recording_status(
                &state.account_id,
                &recording_id,
                RecordingStatus::Transcribing,
            )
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
        process_session(
            &app,
            &rec.id,
            rec.duration_secs,
            None,
            rec.faulted,
            true,
            Level::Clean,
            true,
        );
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

/// The level a take comes out at, from the owner's settings and ⇧.
fn take_level(state: &AppState, shifted: bool) -> Level {
    // Known to have no key: the take cannot be a Rewrite, so the pill must
    // not say it will be. Not yet known is left alone; the Keychain is
    // never read on the way into a recording.
    let no_key = state.rewrite_key.known_present() == Some(false);
    let store = state.store.lock_safe();
    let level = crate::rewrite::level_for_take(
        crate::rewrite::default_level(&store, &state.account_id),
        shifted,
        !no_key && crate::rewrite::rewrite_enabled(&store, &state.account_id),
    );
    crate::rewrite::without_clean_if_off(
        level,
        crate::rewrite::clean_enabled(&store, &state.account_id),
    )
}

/// Why a take is being stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The user stopped it.
    Normal,
    /// The user stopped it with ⇧ held: the other level for this take.
    Shifted,
    /// The recorder gave up (microphone gone, disk write failed). The text
    /// goes to the window, never straight into another app.
    Fault,
}

pub fn stop_and_process(app: AppHandle, how: Stop) {
    let state = app.state::<AppState>();
    // ⇧ at the start or at the stop asks for the other level for this one
    // take. The flag is cleared here so it never carries into the next.
    let shifted = state.take_rewrite.finish() || how == Stop::Shifted;
    let level = take_level(&state, shifted);
    let force_review = how == Stop::Fault;
    let Some(recorder) = state.recorder.lock_safe().take() else {
        return;
    };
    *state.pressed_at.lock_safe() = None;
    *state.take_started_at.lock_safe() = None;
    *state.paused_since.lock_safe() = None;
    sync_recording_controls(&app);
    // Capture the insertion target BEFORE anything else: the frontmost app
    // is where the user was dictating.
    let target = frontmost_app();
    let _ = app.emit("ov://state", "transcribing");

    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let stopping_id = recorder.recording_id().to_string();
        let summary = match recorder.stop() {
            Ok(s) => s,
            Err(e) => {
                // The row stays `recording`; the next launch picks it up.
                state.release(&stopping_id);
                let _ = app.emit(
                    "ov://notice",
                    format!("Stop failed ({e}) — audio is on disk"),
                );
                let _ = app.emit("ov://state", "idle");
                return;
            }
        };
        {
            let store = state.store.lock_safe();
            finish_or_register(
                &store,
                &state.account_id,
                &summary,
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
            level,
            true,
        );
        // Released only now: until the transcript is stored the row still
        // looks unfinished to launch reconciliation.
        state.release(&summary.recording_id);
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
