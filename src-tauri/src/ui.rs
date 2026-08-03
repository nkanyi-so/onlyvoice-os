//! Commands backing the four UI surfaces (history, review, settings, HUD).
//! All data access goes through the account-scoped store; nothing here can
//! reach another account's rows or the network.

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::pipeline;
use crate::state::AppState;

/// The one thing the UI must never touch: the recording being captured
/// right now (CLAUDE.md invariant #1 — deleting it would rip chunk files
/// out from under the live writer).
fn guard_not_live(state: &AppState, id: &str) -> Result<(), String> {
    if state.live_recording_id().as_deref() == Some(id) {
        return Err("this recording is still in progress".into());
    }
    Ok(())
}

#[derive(Serialize)]
pub struct RecordingRow {
    pub id: String,
    pub title: Option<String>,
    pub started_at_ms: u64,
    pub duration_secs: f64,
    pub status: String,
    pub faulted: bool,
    pub audio_deleted: bool,
    pub first_line: Option<String>,
    pub engine: Option<String>,
}

#[derive(Serialize)]
pub struct RecordingDetail {
    pub row: RecordingRow,
    pub transcript_id: Option<String>,
    /// Display text: the user's saved edit when present, else engine output.
    pub transcript: Option<String>,
    pub segments_json: Option<String>,
    pub session_dir: String,
}

fn row_from(store: &ov_store::Store, account: &str, r: &ov_store::Recording) -> RecordingRow {
    let (first_line, engine) = store
        .transcripts_for(account, &r.id)
        .ok()
        .and_then(|ts| ts.last().cloned())
        .map(|t| {
            let first: String = t.text.chars().take(120).collect();
            (Some(first), Some(t.engine))
        })
        .unwrap_or((None, None));
    RecordingRow {
        id: r.id.clone(),
        title: r.title.clone(),
        started_at_ms: r.started_at_ms,
        duration_secs: r.duration_secs,
        status: r.status.as_str().to_string(),
        faulted: r.faulted,
        audio_deleted: r.audio_deleted_at_ms.is_some(),
        first_line,
        engine,
    }
}

#[tauri::command]
pub fn ui_list_recordings(
    app: AppHandle,
    search: Option<String>,
    limit: Option<u32>,
) -> Result<Vec<RecordingRow>, String> {
    let state = app.state::<AppState>();
    let store = state.store.lock().unwrap();
    let recs = store
        .list_recordings(
            &state.account_id,
            limit.unwrap_or(200),
            search.as_deref().filter(|s| !s.trim().is_empty()),
        )
        .map_err(|e| e.to_string())?;
    Ok(recs
        .iter()
        .map(|r| row_from(&store, &state.account_id, r))
        .collect())
}

#[tauri::command]
pub fn ui_recording_detail(app: AppHandle, id: String) -> Result<RecordingDetail, String> {
    let state = app.state::<AppState>();
    let store = state.store.lock().unwrap();
    let rec = store
        .get_recording(&state.account_id, &id)
        .map_err(|e| e.to_string())?;
    let transcripts = store
        .transcripts_for(&state.account_id, &id)
        .map_err(|e| e.to_string())?;
    let latest = transcripts.last();
    Ok(RecordingDetail {
        row: row_from(&store, &state.account_id, &rec),
        transcript_id: latest.map(|t| t.id.clone()),
        transcript: latest.map(|t| t.edited_text.clone().unwrap_or_else(|| t.text.clone())),
        segments_json: latest.and_then(|t| t.segments_json.clone()),
        session_dir: rec.session_dir.clone(),
    })
}

/// Persist a review-window edit (VERIFY §4: edits survive relaunch).
#[tauri::command]
pub fn ui_save_transcript_edit(
    app: AppHandle,
    transcript_id: String,
    text: String,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let store = state.store.lock().unwrap();
    store
        .save_transcript_edit(&state.account_id, &transcript_id, &text)
        .map_err(|e| e.to_string())
}

/// Delete a recording: DB row (cascades) AND its audio directory.
#[tauri::command]
pub fn ui_delete_recording(app: AppHandle, id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    guard_not_live(&state, &id)?;
    // Defense-in-depth: ids are UUIDs; refuse anything path-like outright.
    if id.contains('/') || id.contains("..") {
        return Err("invalid recording id".into());
    }
    let session_dir = state.recordings_dir.join(&id);
    {
        let store = state.store.lock().unwrap();
        store
            .delete_recording(&state.account_id, &id)
            .map_err(|e| e.to_string())?;
    }
    // Only after the row is gone; a failure here leaves an orphan dir, which
    // is harmless (recovery ignores finalized sessions) and disk-visible.
    if session_dir.exists() {
        std::fs::remove_dir_all(&session_dir).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn ui_retranscribe(app: AppHandle, id: String) -> Result<(), String> {
    retranscribe_impl(app, id, false)
}

/// Retry from the HUD's error pill: same as re-transcribe, plus the HUD
/// lifecycle — clear the fault pin and re-arm click-through server-side
/// (ordering with mark_failed matters; the frontend must not race it), and
/// dismiss the pill once a successful retry completes.
#[tauri::command]
pub fn ui_retry(app: AppHandle, id: String) -> Result<(), String> {
    retranscribe_impl(app, id, true)
}

fn retranscribe_impl(app: AppHandle, id: String, hud: bool) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    let state = app.state::<AppState>();
    guard_not_live(&state, &id)?;
    let rec = {
        let store = state.store.lock().unwrap();
        let rec = store
            .get_recording(&state.account_id, &id)
            .map_err(|e| e.to_string())?;
        if rec.audio_deleted_at_ms.is_some() {
            return Err("audio was deleted by retention — cannot re-transcribe".into());
        }
        store
            .set_recording_status(&state.account_id, &id, ov_store::RecordingStatus::Transcribing)
            .map_err(|e| e.to_string())?;
        rec
    };
    if hud {
        // Unpin now; a re-failure inside process_session re-pins via
        // mark_failed (which also lifts click-through again — after this).
        state.hud_fault.store(false, Ordering::SeqCst);
        if let Some(w) = app.get_webview_window("hud") {
            let _ = w.set_ignore_cursor_events(true);
        }
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        pipeline::process_session(&handle, &rec.id, rec.duration_secs, None, rec.faulted, false, false);
        let _ = handle.emit("ov://history-changed", ());
        if hud {
            let state = handle.state::<AppState>();
            // Success ⇒ hud_fault still clear ⇒ dismiss the pill. A re-fault
            // set it back and the pill (re-pinned, clickable) stays.
            if !state.hud_fault.load(Ordering::SeqCst) && !state.is_recording() {
                let _ = handle.emit("ov://state", "idle");
                pipeline::hud_hide(&handle);
            }
        }
    });
    Ok(())
}

#[tauri::command]
pub fn ui_get_settings(app: AppHandle) -> Result<serde_json::Value, String> {
    let state = app.state::<AppState>();
    let store = state.store.lock().unwrap();
    let get = |k: &str| store.get_setting(&state.account_id, k).ok().flatten();
    Ok(serde_json::json!({
        "insert_threshold_secs": get("insert_threshold_secs").unwrap_or_else(|| "45".into()),
        "audio_retention_days": get("audio_retention_days").unwrap_or_else(|| "90".into()),
        "asr_engine": get("asr_engine").unwrap_or_else(|| "parakeet-tdt-0.6b-v3-int8".into()),
        "hotkey": "⌥Space",
        "account_name": store.get_account(&state.account_id).map(|a| a.display_name).unwrap_or_default(),
    }))
}

#[tauri::command]
pub fn ui_set_setting(app: AppHandle, key: String, value: String) -> Result<(), String> {
    const ALLOWED: [&str; 3] = ["insert_threshold_secs", "audio_retention_days", "asr_engine"];
    if !ALLOWED.contains(&key.as_str()) {
        return Err(format!("unknown setting {key}"));
    }
    let state = app.state::<AppState>();
    let store = state.store.lock().unwrap();
    store
        .set_setting(&state.account_id, &key, &value)
        .map_err(|e| e.to_string())?;
    if key == "asr_engine" {
        let _ = app.emit("ov://notice", "Engine change applies on next launch");
    }
    Ok(())
}

#[tauri::command]
pub fn ui_dictionary(app: AppHandle) -> Result<Vec<String>, String> {
    let state = app.state::<AppState>();
    let store = state.store.lock().unwrap();
    store.dictionary(&state.account_id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn ui_dictionary_add(app: AppHandle, phrase: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let store = state.store.lock().unwrap();
    store
        .add_dictionary_entry(&state.account_id, &phrase)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn ui_dictionary_remove(app: AppHandle, phrase: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let store = state.store.lock().unwrap();
    store
        .remove_dictionary_entry(&state.account_id, &phrase)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn ui_copy(text: String) {
    ov_mac::set_clipboard(&text);
}

/// Review window "Insert into <app>": hide the window, re-activate the app
/// the user was dictating into, insert.
#[tauri::command]
pub fn ui_review_insert(app: AppHandle, text: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let target = state.review_target.lock().unwrap().clone();
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.hide();
    }
    std::thread::spawn(move || {
        if let Some(t) = &target {
            ov_mac::activate_app(&t.bundle_id);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        match ov_mac::insert_text(&text, ov_mac::InsertMethod::PasteRestore) {
            Ok(_) => {}
            Err(_) => ov_mac::set_clipboard(&text),
        }
    });
    Ok(())
}

/// Toggle whether the HUD accepts clicks (only the error state needs them —
/// otherwise it is click-through so it never blocks the app underneath).
#[tauri::command]
pub fn ui_hud_interactive(app: AppHandle, interactive: bool) {
    if let Some(w) = app.get_webview_window("hud") {
        let _ = w.set_ignore_cursor_events(!interactive);
    }
}
