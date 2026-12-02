//! A finished session to text in the right place: transcribe, decide the
//! route, polish, and insert, copy or open review.

use std::time::{Duration, Instant};

use ov_asr::AsrEngine;
use ov_audio::{wav, Manifest};
use ov_mac::{frontmost_app, insert_text, FrontmostApp, InsertMethod, MacError};
use ov_store::RecordingStatus;
use tauri::{AppHandle, Emitter, Manager};

use crate::rewrite::{Attempt, Level};
use crate::state::{AppState, EngineSlot};
use crate::sync::LockExt;

/// How long a transcription job will wait for the engine loader before
/// giving up (the row stays reconcilable — it is retried next launch).
const ENGINE_WAIT: Duration = Duration::from_secs(180);

// ── delivery routing (pure, unit-tested — VERIFY §4) ───────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Paste at the cursor of the app the user dictated in.
    Insert,
    /// Open the review window (long, suspect, or one the app must show).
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

/// Open the review window for a recording (long memos, flagged/faulted
/// transcripts). Remembers the dictation target for "Insert into X".
fn open_review(app: &AppHandle, recording_id: &str, target: Option<FrontmostApp>) {
    let state = app.state::<AppState>();
    let target_name = target.as_ref().map(|t| t.name.clone());
    *state.review_target.lock_safe() = target;
    let duration_secs = state
        .store
        .lock_safe()
        .get_recording(&state.account_id, recording_id)
        .map(|r| r.duration_secs)
        .unwrap_or(0.0);
    // The pill: "Ready to read 5:12".
    let _ = app.emit(
        "ov://ready",
        serde_json::json!({ "duration_secs": duration_secs }),
    );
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

/// Run `f` with the loaded engine, waiting (bounded) for the background
/// loader first. Errors leave the recording reconcilable — never lost.
fn with_engine<T>(
    state: &AppState,
    f: impl FnOnce(&mut AsrEngine) -> T,
) -> std::result::Result<T, String> {
    let (lock, cvar) = &*state.engine;
    let mut slot = lock.lock_safe();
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
                slot = crate::sync::wait_timeout_safe(cvar, slot, deadline - now);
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
    level: Level,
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
        let store = state.store.lock_safe();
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
        let store = state.store.lock_safe();
        store
            .list_corrections(
                &state.account_id,
                Some(ov_store::CorrectionStatus::Approved),
            )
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
        let store = state.store.lock_safe();
        let segments = serde_json::to_string(
            &result
                .segments
                .iter()
                .map(
                    |s| serde_json::json!({"start_s": s.start_s, "end_s": s.end_s, "text": s.text}),
                )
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
        let title: String = result
            .text
            .split_whitespace()
            .take(7)
            .collect::<Vec<_>>()
            .join(" ");
        if !title.is_empty() {
            let _ = store.set_recording_title(&state.account_id, recording_id, &title);
        }
        let status = status_after_transcription(row.is_some(), chunk_gaps);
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
            polish_in_background(
                app,
                recording_id,
                transcript_id,
                result.text.clone(),
                dictionary,
                level,
            );
        }
        Some((route, now_front)) => {
            // Insert/Clipboard: one short-deadline polish attempt inline.
            // The fallback (polish off, slow, or held back) is the stored
            // transcript minus hesitation sounds and stutters — the stored
            // transcript itself is never rewritten.
            let mut delivery_text = ov_asr::strip_disfluencies(&result.text);
            let mut retry_in_background = false;
            if level == Level::AsSpoken {
                // Exactly what was said. Clean is still made afterwards, off
                // the insert path, so it is there in the window.
                delivery_text = result.text.clone();
                retry_in_background = true;
            } else if polish_enabled(&state) && state.polish.available() {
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
                                    "Clean was set aside ({}). Your words went in as spoken.",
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
            // A Rewrite take: the hosted model gets the transcript text, with
            // a short limit so the insert is not held up. Whatever goes
            // wrong, the Clean text above is what gets delivered.
            if level == Level::Rewrite {
                let _ = app.emit("ov://state", "rewriting");
                match rewrite_and_store(
                    app,
                    &state,
                    recording_id,
                    &transcript_id,
                    &result.text,
                    Some(DELIVERY_REWRITE_DEADLINE_SECS),
                ) {
                    Attempt::Used(text) => delivery_text = text,
                    Attempt::SetAside(_) => {
                        let _ = app.emit(
                            "ov://notice",
                            format!("Rewrite set aside — {}", fallback_note(&state)),
                        );
                    }
                    Attempt::Unavailable(why) => {
                        let _ =
                            app.emit("ov://notice", format!("{why} — {}", fallback_note(&state)));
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
                            if outcome.clipboard == ov_mac::ClipboardAfter::RestoreFailed {
                                let _ = app.emit(
                                    "ov://notice",
                                    "Inserted, but your clipboard could not be put back — it is empty now",
                                );
                            }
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
                // The rewrite (if any) already ran above; only Clean is owed.
                polish_in_background(
                    app,
                    recording_id,
                    transcript_id,
                    result.text.clone(),
                    dictionary,
                    Level::Clean,
                );
            } else {
                title_in_background(app, recording_id, delivery_text);
            }
        }
    }
}

/// The status a recording gets once the engine has returned text.
///
/// `Done` is the status that lets retention delete the audio later, so it
/// is given only when the transcript is really in the database. If storing
/// it failed, the recording stays `Failed` with no transcript: its audio is
/// kept and the next launch transcribes it again. The text is still
/// delivered now, because the speaker is waiting for it.
pub(super) fn status_after_transcription(
    transcript_stored: bool,
    chunk_gaps: u32,
) -> RecordingStatus {
    if transcript_stored && chunk_gaps == 0 {
        RecordingStatus::Done
    } else {
        RecordingStatus::Failed
    }
}

/// Delivery-path polish deadline: warm ≈1.5s fits easily; a cold model blows
/// it and degrades to raw + background retry instead of stalling the insert.
const DELIVERY_POLISH_DEADLINE_SECS: u64 = 10;

/// Limit for a rewrite on the insert path. The comparison measured 2 to 3
/// seconds for short takes; past this the Clean text is inserted.
const DELIVERY_REWRITE_DEADLINE_SECS: u64 = 15;

/// Ask the hosted model to rewrite `raw` and store what comes back as a
/// polish row against the transcript: a rewrite that passed the checker
/// with no issues, one it rejected with the reasons (kept for viewing).
/// No lock is held while the request runs. With no key, nothing is sent.
pub(crate) fn rewrite_and_store(
    app: &AppHandle,
    state: &AppState,
    recording_id: &str,
    transcript_id: &Option<String>,
    raw: &str,
    deadline_secs: Option<u64>,
) -> Attempt {
    let model = {
        let store = state.store.lock_safe();
        crate::rewrite::model_setting(&store, &state.account_id)
    };
    let client = state.rewrite_key.get().map(|key| {
        let client = ov_polish::AnthropicClient::new(&key, &model);
        match deadline_secs {
            Some(secs) => client.with_timeout(secs),
            None => client,
        }
    });
    let result = crate::rewrite::send_and_store(
        &state.store,
        &state.account_id,
        recording_id,
        transcript_id.as_deref(),
        client.as_ref(),
        raw,
        friendly_issues,
        // The take is marked as sent: have the window read it again now,
        // while the request is still out.
        || {
            let _ = app.emit("ov://history-changed", ());
        },
    );
    // And again once it is over, whatever became of it.
    let _ = app.emit("ov://history-changed", ());
    result
}

/// What a take falls back to when its rewrite is not used, for notices.
pub(crate) fn fallback_note(state: &AppState) -> &'static str {
    if polish_enabled(state) {
        "Clean used"
    } else {
        "left as spoken"
    }
}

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
    let store = state.store.lock_safe();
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
    level: Level,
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
        if level == Level::Rewrite {
            let _ = app.emit(
                "ov://rewrite",
                serde_json::json!({ "recording_id": recording_id, "state": "start" }),
            );
            let result = rewrite_and_store(&app, &state, &recording_id, &transcript_id, &raw, None);
            if let Attempt::Unavailable(why) = &result {
                let _ = app.emit("ov://notice", format!("{why} — {}", fallback_note(&state)));
            }
            let _ = app.emit(
                "ov://rewrite",
                serde_json::json!({ "recording_id": recording_id, "state": result.status() }),
            );
            let _ = app.emit("ov://history-changed", ());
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
    if let Ok(title) = ov_polish::title(&state.polish, text) {
        let clean = title.lines().next().unwrap_or_default().trim().to_string();
        if !clean.is_empty() && clean.split_whitespace().count() <= 12 {
            let store = state.store.lock_safe();
            let _ = store.set_recording_title(&state.account_id, recording_id, &clean);
            drop(store);
            let _ = app.emit("ov://history-changed", ());
        }
    }
}

pub(crate) fn polish_enabled(state: &AppState) -> bool {
    state
        .store
        .lock_safe()
        .get_setting(&state.account_id, "polish_enabled")
        .ok()
        .flatten()
        .map(|v| v != "false")
        .unwrap_or(true)
}

fn insert_threshold(state: &AppState) -> f64 {
    state
        .store
        .lock_safe()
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
        let store = state.store.lock_safe();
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

#[cfg(test)]
mod status_tests {
    use super::status_after_transcription;
    use ov_store::{RecordingStatus, Store};

    #[test]
    fn done_needs_a_stored_transcript_and_whole_audio() {
        assert_eq!(status_after_transcription(true, 0), RecordingStatus::Done);
        assert_eq!(
            status_after_transcription(false, 0),
            RecordingStatus::Failed
        );
        assert_eq!(status_after_transcription(true, 2), RecordingStatus::Failed);
    }

    /// Audit finding 3, case 3, end to end at the store: when the transcript
    /// could not be stored, the recording is retried at next launch and its
    /// audio is never offered to retention.
    #[test]
    fn a_recording_whose_transcript_was_not_stored_keeps_its_audio_and_is_retried() {
        let store = Store::open_in_memory().unwrap();
        let account = store.ensure_default_account().unwrap().id;
        store
            .insert_recording("rec", &account, "dir", 1_000, None)
            .unwrap();
        store
            .finish_recording(
                &account,
                "rec",
                2_000,
                5.0,
                false,
                RecordingStatus::Transcribing,
            )
            .unwrap();
        // The transcript insert failed, so no row exists.
        store
            .set_recording_status(&account, "rec", status_after_transcription(false, 0))
            .unwrap();

        let retried: Vec<String> = store
            .recordings_needing_transcription(&account)
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(retried, vec!["rec"]);
        let a_year_later = 2_000 + 365 * 24 * 60 * 60 * 1000;
        assert!(store
            .recordings_with_expired_audio(&account, a_year_later, 90)
            .unwrap()
            .is_empty());
    }
}

#[cfg(test)]
mod route_tests {
    use super::{decide_route, Route};

    #[test]
    fn short_clean_dictation_inserts() {
        assert_eq!(
            decide_route(0, false, false, false, 8.0, 45.0, false),
            Route::Insert
        );
    }

    #[test]
    fn long_recordings_review() {
        assert_eq!(
            decide_route(0, false, false, false, 46.0, 45.0, false),
            Route::Review
        );
    }

    #[test]
    fn threshold_boundary_inserts() {
        assert_eq!(
            decide_route(0, false, false, false, 45.0, 45.0, false),
            Route::Insert
        );
    }

    #[test]
    fn suspect_text_never_auto_inserts() {
        // DECISIONS #11: flagged, faulted, or gapped transcripts get eyes.
        assert_eq!(
            decide_route(0, false, true, false, 5.0, 45.0, false),
            Route::Review
        );
        assert_eq!(
            decide_route(0, true, false, false, 5.0, 45.0, false),
            Route::Review
        );
        assert_eq!(
            decide_route(1, false, false, false, 5.0, 45.0, false),
            Route::Review
        );
    }

    #[test]
    fn a_take_the_app_must_show_goes_to_review_even_when_short_and_clean() {
        // Set for a take the recorder gave up on and for a recovered discard.
        // The ⇧ modifier no longer does this: it makes the take a Rewrite.
        assert_eq!(
            decide_route(0, false, false, true, 3.0, 45.0, false),
            Route::Review
        );
    }

    #[test]
    fn always_review_threshold() {
        assert_eq!(
            decide_route(0, false, false, false, 1.0, 0.0, false),
            Route::Review
        );
    }

    #[test]
    fn app_switch_goes_to_clipboard_not_wrong_app() {
        assert_eq!(
            decide_route(0, false, false, false, 8.0, 45.0, true),
            Route::Clipboard
        );
    }

    #[test]
    fn review_outranks_app_switch() {
        // A long recording that also saw an app switch still opens review.
        assert_eq!(
            decide_route(0, false, false, false, 90.0, 45.0, true),
            Route::Review
        );
    }
}
