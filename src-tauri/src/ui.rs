//! Commands backing the four UI surfaces (history, review, settings, HUD).
//! All data access goes through the account-scoped store; nothing here can
//! reach another account's rows or the network.

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::pipeline;
use crate::state::AppState;
use crate::sync::LockExt;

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
    /// Thrown away mid-capture; recoverable until `discard_expires_at_ms`.
    pub discarded: bool,
    pub discard_expires_at_ms: Option<u64>,
}

#[derive(Serialize)]
pub struct RecordingDetail {
    pub row: RecordingRow,
    pub transcript_id: Option<String>,
    /// Raw transcript: the user's saved edit when present, else engine output.
    pub transcript: Option<String>,
    pub segments_json: Option<String>,
    pub session_dir: String,
    pub polish_id: Option<String>,
    /// Polished text (edited-or-original), when a polish exists.
    pub polish: Option<String>,
    pub polish_model: Option<String>,
    pub polish_latency_ms: Option<u64>,
    /// Human-readable gate findings; Some ⇒ the polish was held back and the
    /// UI must badge it (it never replaced the raw text automatically).
    pub polish_issues: Option<String>,
    /// The newest rewrite of this take, when one was ever made. Its
    /// existence means the transcript text was sent to the hosted model.
    pub rewrite_id: Option<String>,
    /// True once this take's text has been sent for a rewrite, whether or
    /// not anything usable came back. The window's trust line follows it.
    pub rewrite_sent: bool,
    pub rewrite: Option<String>,
    pub rewrite_model: Option<String>,
    /// Some ⇒ the checker set this rewrite aside; the take stays at Clean
    /// and the rewrite is only shown when the owner asks to see it.
    pub rewrite_issues: Option<String>,
}

fn row_from(
    store: &ov_store::Store,
    account: &str,
    r: &ov_store::Recording,
    discards: &crate::discard::Discards,
) -> RecordingRow {
    let discarded_at = discards.get(&r.id).copied();
    // Only the opening of the transcript: a row shows one line, and the
    // list can be hundreds of takes long.
    let (first_line, engine) = match store.transcript_head(account, &r.id, 120) {
        Ok(Some((head, engine))) => (Some(head), Some(engine)),
        _ => (None, None),
    };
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
        discarded: discarded_at.is_some(),
        discard_expires_at_ms: discarded_at.map(|at| at + crate::discard::GRACE_MS),
    }
}

/// How many rows the list must ask for so that it reaches back to
/// `since_ms`: at least `limit`, and every take that started at or after
/// that time. `times` is newest first.
fn rows_to_reach(times: &[u64], limit: u32, since_ms: Option<u64>) -> u32 {
    let Some(since) = since_ms else { return limit };
    let reaching = times.iter().take_while(|&&t| t >= since).count();
    limit.max(u32::try_from(reaching).unwrap_or(u32::MAX))
}

/// The rows of the list. For kept takes: the newest `limit`, or more when
/// `since_ms` asks the list to reach back to a day further down ("jump to
/// a day"). For discarded takes: all of them, however many takes have been
/// made since, because each must stay reachable for its whole day of grace.
///
/// Discards are a settings value, not a column, so they are filtered here
/// after the query. The query therefore asks for enough extra rows to make
/// up for the ones filtered out, and the result is cut to `limit` after.
fn list_rows(
    store: &ov_store::Store,
    account_id: &str,
    search: Option<&str>,
    limit: u32,
    want_discarded: bool,
    since_ms: Option<u64>,
) -> Result<Vec<RecordingRow>, String> {
    let discards = crate::discard::load(store, account_id);
    let mut limit = limit;
    if since_ms.is_some() && search.is_none() && !want_discarded {
        let times: Vec<u64> = store
            .recording_times(account_id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|(id, _)| !discards.contains_key(id))
            .map(|(_, at)| at)
            .collect();
        limit = rows_to_reach(&times, limit, since_ms);
    }
    let fetch = if want_discarded {
        u32::MAX
    } else {
        limit.saturating_add(u32::try_from(discards.len()).unwrap_or(u32::MAX))
    };
    let recs = store
        .list_recordings(account_id, fetch, search)
        .map_err(|e| e.to_string())?;
    let mut rows: Vec<RecordingRow> = recs
        .iter()
        .filter(|r| discards.contains_key(&r.id) == want_discarded)
        .map(|r| row_from(store, account_id, r, &discards))
        .collect();
    if !want_discarded {
        rows.truncate(limit as usize);
    }
    Ok(rows)
}

/// The window asks for a screenful and then for more as the list is
/// scrolled; see [`list_rows`].
#[tauri::command]
pub fn ui_list_recordings(
    app: AppHandle,
    search: Option<String>,
    limit: Option<u32>,
    discarded: Option<bool>,
    since_ms: Option<u64>,
) -> Result<Vec<RecordingRow>, String> {
    let state = app.state::<AppState>();
    let store = state.store.lock_safe();
    list_rows(
        &store,
        &state.account_id,
        search.as_deref().filter(|s| !s.trim().is_empty()),
        limit.unwrap_or(200),
        discarded.unwrap_or(false),
        since_ms,
    )
}

/// When each kept take started, newest first (or each discarded one).
/// Numbers only: the window turns them into the list of days to jump to
/// and knows from the count whether there are more takes to load.
#[tauri::command]
pub fn ui_take_times(app: AppHandle, discarded: Option<bool>) -> Result<Vec<u64>, String> {
    let state = app.state::<AppState>();
    let store = state.store.lock_safe();
    let want_discarded = discarded.unwrap_or(false);
    let discards = crate::discard::load(&store, &state.account_id);
    Ok(store
        .recording_times(&state.account_id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|(id, _)| discards.contains_key(id) == want_discarded)
        .map(|(_, at)| at)
        .collect())
}

#[tauri::command]
pub fn ui_recording_detail(app: AppHandle, id: String) -> Result<RecordingDetail, String> {
    let state = app.state::<AppState>();
    let store = state.store.lock_safe();
    let rec = store
        .get_recording(&state.account_id, &id)
        .map_err(|e| e.to_string())?;
    let transcripts = store
        .transcripts_for(&state.account_id, &id)
        .map_err(|e| e.to_string())?;
    let latest = transcripts.last();
    // Clean and Rewrite share the polishes table; a rewrite must never be
    // shown as the local polish.
    let (polish, rewrite) = latest
        .and_then(|t| store.polishes_for(&state.account_id, &t.id).ok())
        .map(crate::rewrite::split_levels)
        .unwrap_or((None, None));
    Ok(RecordingDetail {
        row: row_from(
            &store,
            &state.account_id,
            &rec,
            &crate::discard::load(&store, &state.account_id),
        ),
        transcript_id: latest.map(|t| t.id.clone()),
        transcript: latest.map(|t| t.edited_text.clone().unwrap_or_else(|| t.text.clone())),
        segments_json: latest.and_then(|t| t.segments_json.clone()),
        session_dir: rec.session_dir.clone(),
        polish_id: polish.as_ref().map(|p| p.id.clone()),
        polish: polish
            .as_ref()
            .map(|p| p.edited_text.clone().unwrap_or_else(|| p.text.clone())),
        polish_model: polish.as_ref().map(|p| p.model.clone()),
        polish_latency_ms: polish.as_ref().and_then(|p| p.latency_ms),
        polish_issues: polish
            .as_ref()
            .and_then(|p| p.gate_issues.clone())
            .filter(|s| !s.is_empty()),
        rewrite_id: rewrite.as_ref().map(|p| p.id.clone()),
        // A stored rewrite proves a send too (takes from before the mark).
        rewrite_sent: crate::rewrite::shows_as_sent(
            &store,
            &state.account_id,
            &rec.id,
            rewrite.is_some(),
        ),
        rewrite: rewrite
            .as_ref()
            .map(|p| p.edited_text.clone().unwrap_or_else(|| p.text.clone())),
        rewrite_model: rewrite.as_ref().map(|p| p.model.clone()),
        rewrite_issues: rewrite
            .as_ref()
            .and_then(|p| p.gate_issues.clone())
            .filter(|s| !s.is_empty()),
    })
}

/// Re-run polish for a recording (SPEC: "re-polish any past recording").
/// Background; the review refreshes via history-changed.
#[tauri::command(async)]
pub fn ui_repolish(app: AppHandle, id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    if !state.polish.available() {
        return Err("Ollama isn't running — start it to polish".into());
    }
    let (transcript_id, raw, dictionary) = {
        let store = state.store.lock_safe();
        let ts = store
            .transcripts_for(&state.account_id, &id)
            .map_err(|e| e.to_string())?;
        let t = ts.last().ok_or("no transcript yet")?;
        let dict = store.dictionary(&state.account_id).unwrap_or_default();
        (
            t.id.clone(),
            t.edited_text.clone().unwrap_or_else(|| t.text.clone()),
            dict,
        )
    };
    let handle = app.clone();
    std::thread::spawn(move || {
        let state = handle.state::<AppState>();
        if let Ok(outcome) = ov_polish::polish(&state.polish, &raw, &dictionary) {
            crate::pipeline::store_polish_public(&state, &Some(transcript_id), &outcome);
            let _ = handle.emit("ov://history-changed", ());
        } else {
            let _ = handle.emit(
                "ov://notice",
                "Clean didn't finish. Your words are unchanged.",
            );
        }
    });
    Ok(())
}

/// Rewrite one take with the hosted model. This is the only command that
/// sends anything off this Mac: the transcript text of this take, nothing
/// else. Background; the window refreshes via history-changed.
#[tauri::command(async)]
pub fn ui_rewrite(app: AppHandle, id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    if !crate::rewrite::rewrite_enabled(&state.store.lock_safe(), &state.account_id) {
        return Err("Rewrite is turned off in Settings".into());
    }
    if !state.rewrite_key.is_present() {
        return Err("Rewrite needs an API key — add one in Settings".into());
    }
    let (transcript_id, raw) = {
        let store = state.store.lock_safe();
        let ts = store
            .transcripts_for(&state.account_id, &id)
            .map_err(|e| e.to_string())?;
        let t = ts.last().ok_or("no transcript yet")?;
        (
            t.id.clone(),
            t.edited_text.clone().unwrap_or_else(|| t.text.clone()),
        )
    };
    let handle = app.clone();
    std::thread::spawn(move || {
        let state = handle.state::<AppState>();
        let _ = handle.emit(
            "ov://rewrite",
            serde_json::json!({ "recording_id": id, "state": "start" }),
        );
        let result = crate::pipeline::rewrite_and_store(
            &handle,
            &state,
            &id,
            &Some(transcript_id),
            &raw,
            None,
        );
        if let crate::rewrite::Attempt::Unavailable(why) = &result {
            let _ = handle.emit(
                "ov://notice",
                format!("{why} — {}", crate::pipeline::fallback_note(&state)),
            );
        }
        let _ = handle.emit(
            "ov://rewrite",
            serde_json::json!({ "recording_id": id, "state": result.status() }),
        );
        let _ = handle.emit("ov://history-changed", ());
    });
    Ok(())
}

/// Store the Rewrite API key in the Keychain. The key is never echoed back,
/// stored in the database or written to a log.
#[tauri::command(async)]
pub fn ui_rewrite_key_set(app: AppHandle, key: String) -> Result<(), String> {
    app.state::<AppState>().rewrite_key.set(&key)
}

#[tauri::command(async)]
pub fn ui_rewrite_key_clear(app: AppHandle) -> Result<(), String> {
    app.state::<AppState>().rewrite_key.clear()
}

/// Persist a review-window edit of the POLISHED text.
#[tauri::command]
pub fn ui_save_polish_edit(app: AppHandle, polish_id: String, text: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let store = state.store.lock_safe();
    store
        .save_polish_edit(&state.account_id, &polish_id, &text)
        .map_err(|e| e.to_string())
}

// ── corrections (learned vocabulary) ───────────────────────────────────────

#[derive(Serialize)]
pub struct CorrectionRow {
    pub id: String,
    pub heard: String,
    pub meant: String,
    pub hits: u32,
    pub status: String,
    /// False when the rule is too ambiguous to ever auto-apply (e.g. a bare
    /// single short word) — the UI explains that it stays a dictionary hint.
    pub auto_applicable: bool,
}

#[tauri::command]
pub fn ui_corrections(app: AppHandle) -> Result<Vec<CorrectionRow>, String> {
    let state = app.state::<AppState>();
    let store = state.store.lock_safe();
    Ok(store
        .list_corrections(&state.account_id, None)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|c| c.status != ov_store::CorrectionStatus::Rejected)
        .map(|c| CorrectionRow {
            auto_applicable: ov_asr::is_auto_applicable(&c.heard, &c.meant),
            id: c.id,
            heard: c.heard,
            meant: c.meant,
            hits: c.hits,
            status: c.status.as_str().to_string(),
        })
        .collect())
}

#[tauri::command]
pub fn ui_set_correction(app: AppHandle, id: String, status: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let parsed = ov_store::CorrectionStatus::parse(&status).map_err(|e| e.to_string())?;
    let store = state.store.lock_safe();
    // Approving a rule also makes its canonical form a dictionary hint.
    if parsed == ov_store::CorrectionStatus::Approved {
        if let Ok(list) = store.list_corrections(&state.account_id, None) {
            if let Some(c) = list.iter().find(|c| c.id == id) {
                let _ = store.add_dictionary_entry(&state.account_id, &c.meant);
            }
        }
    }
    store
        .set_correction_status(&state.account_id, &id, parsed)
        .map_err(|e| e.to_string())
}

/// One-time backfill: mine every edit already in the history. Nothing is
/// applied — everything lands as a suggestion for review. Returns
/// (suggestions_found, of_which_auto_applyable).
#[tauri::command]
pub fn ui_learn_from_history(app: AppHandle) -> Result<(usize, usize), String> {
    let state = app.state::<AppState>();
    let store = state.store.lock_safe();
    let pairs = store
        .all_edit_pairs(&state.account_id)
        .map_err(|e| e.to_string())?;
    let (mut rules, mut terms) = (0usize, 0usize);
    for (before, after) in pairs {
        for rule in ov_asr::mine_corrections(&before, &after) {
            if store
                .upsert_correction(&state.account_id, &rule.heard, &rule.meant)
                .is_ok()
            {
                rules += 1;
                if ov_asr::is_auto_applicable(&rule.heard, &rule.meant) {
                    terms += 1;
                }
            }
        }
    }
    Ok((rules, terms))
}

/// Persist a review-window edit (VERIFY §4: edits survive relaunch).
#[tauri::command]
pub fn ui_save_transcript_edit(
    app: AppHandle,
    transcript_id: String,
    text: String,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let store = state.store.lock_safe();
    store
        .save_transcript_edit(&state.account_id, &transcript_id, &text)
        .map_err(|e| e.to_string())
}

/// Mine an edit for vocabulary the app got wrong. Replacement rules land as
/// suggestions (they need approval — a wrong rule corrupts future text);
/// canonical terms go straight into the dictionary, which only ever biases
/// recognition and can be removed in Settings.
/// Record the word fixes an edit contains, and return the ones worth
/// offering to make permanent right there in the sheet.
///
/// Recording is a suggestion only. Nothing reaches the dictionary or the
/// correction pass until the owner says "Always" (in the sheet) or "Always
/// fix" (in settings): an unapproved write would let ordinary editorial
/// rewrites bias recognition.
/// Called when an edit has settled (the owner left the text, changed level,
/// inserted or copied), with the text as it was when they started and as it
/// is now. Saving happens far more often, mid-word; learning from those
/// half-typed states would offer fixes like "sanches" to "Sanch".
#[tauri::command]
pub fn ui_learn_from_edit(
    app: AppHandle,
    before: String,
    after: String,
) -> Result<Vec<CorrectionRow>, String> {
    let state = app.state::<AppState>();
    let store = state.store.lock_safe();
    Ok(learn_from_edit(&state, &store, &before, &after))
}

fn learn_from_edit(
    state: &AppState,
    store: &ov_store::Store,
    before: &str,
    after: &str,
) -> Vec<CorrectionRow> {
    if before.is_empty() || before == after {
        return Vec::new();
    }
    let mined = ov_asr::mine_corrections(before, after);
    for rule in &mined {
        let _ = store.upsert_correction(&state.account_id, &rule.heard, &rule.meant);
    }
    let known = store
        .list_corrections(&state.account_id, None)
        .unwrap_or_default();
    offers_for(&mined, known)
}

/// Of the fixes just mined from an edit, the ones to offer: still only a
/// suggestion (not already approved, not dismissed) and safe to apply
/// automatically. A fix that is too ambiguous to ever auto-apply is not
/// offered, because "Always" would be a promise the app cannot keep.
fn offers_for(mined: &[ov_asr::MinedRule], known: Vec<ov_store::Correction>) -> Vec<CorrectionRow> {
    known
        .into_iter()
        .filter(|c| c.status == ov_store::CorrectionStatus::Suggested)
        .filter(|c| {
            mined
                .iter()
                .any(|m| m.heard.trim().to_lowercase() == c.heard && m.meant.trim() == c.meant)
        })
        .filter(|c| ov_asr::is_auto_applicable(&c.heard, &c.meant))
        .map(|c| CorrectionRow {
            auto_applicable: true,
            id: c.id,
            heard: c.heard,
            meant: c.meant,
            hits: c.hits,
            status: c.status.as_str().to_string(),
        })
        .collect()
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
    // Audio first, then the row, under the store lock. Launch registers any
    // finished session that has no row, so deleting the row first and then
    // failing on the files would bring a deleted recording back.
    let store = state.store.lock_safe();
    store
        .get_recording(&state.account_id, &id)
        .map_err(|e| e.to_string())?;
    if session_dir.exists() {
        std::fs::remove_dir_all(&session_dir).map_err(|e| e.to_string())?;
    }
    store
        .delete_recording(&state.account_id, &id)
        .map_err(|e| e.to_string())?;
    crate::rewrite::forget_sent(&store, &state.account_id, &id);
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
        let store = state.store.lock_safe();
        let rec = store
            .get_recording(&state.account_id, &id)
            .map_err(|e| e.to_string())?;
        if rec.audio_deleted_at_ms.is_some() {
            return Err("audio was deleted by retention — cannot re-transcribe".into());
        }
        store
            .set_recording_status(
                &state.account_id,
                &id,
                ov_store::RecordingStatus::Transcribing,
            )
            .map_err(|e| e.to_string())?;
        // Transcribing a discarded take is a decision to keep it.
        let _ = crate::discard::unmark(&store, &state.account_id, &id);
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
        pipeline::process_session(
            &handle,
            &rec.id,
            rec.duration_secs,
            None,
            rec.faulted,
            false,
            crate::rewrite::Level::Clean,
            false,
        );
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

/// Other settings a change carries with it. Choosing Clean as the standing
/// level asks for the local clean-up, so it switches that on if an earlier
/// version had it off. Choosing As spoken or Rewrite asks for no such
/// thing, and leaves an "off" alone.
fn settings_implied_by(key: &str, value: &str) -> Vec<(&'static str, &'static str)> {
    if key == "default_level" && value == "clean" {
        vec![("polish_enabled", "true")]
    } else {
        Vec::new()
    }
}

#[tauri::command(async)]
pub fn ui_get_settings(app: AppHandle, check_key: bool) -> Result<serde_json::Value, String> {
    let state = app.state::<AppState>();
    // Probe before taking the store lock: a network wait must never be held
    // against the lock the recording path needs.
    let ollama_available = state.polish.available();
    // Same for the Keychain, which may show a prompt.
    // Only when asked (settings is open): the main window loads at launch,
    // and launch must never read the Keychain. Otherwise report what this
    // run already knows, which may be nothing (null).
    let rewrite_key_present: Option<bool> = if check_key {
        Some(state.rewrite_key.is_present())
    } else {
        state.rewrite_key.known_present()
    };
    let hotkey_problem = state.hotkey_problem.lock_safe().clone();
    let store = state.store.lock_safe();
    let get = |k: &str| store.get_setting(&state.account_id, k).ok().flatten();
    Ok(serde_json::json!({
        "insert_threshold_secs": get("insert_threshold_secs").unwrap_or_else(|| "45".into()),
        "audio_retention_days": get("audio_retention_days").unwrap_or_else(|| "90".into()),
        "asr_engine": get("asr_engine").unwrap_or_else(|| "whisper-large-v3-turbo-q5".into()),
        "polish_enabled": get("polish_enabled").unwrap_or_else(|| "true".into()),
        "polish_keepalive_min": get("polish_keepalive_min").unwrap_or_else(|| "30".into()),
        // The stored choice (applies on next launch) and what is loaded now.
        "polish_model": get("polish_model").unwrap_or_else(|| state.polish.model().to_string()),
        "polish_model_running": state.polish.model().to_string(),
        "ollama_available": ollama_available,
        "rewrite_model": crate::rewrite::model_setting(&store, &state.account_id),
        "rewrite_key_present": rewrite_key_present,
        "hotkey_problem": hotkey_problem,
        "rewrite_enabled": crate::rewrite::rewrite_enabled(&store, &state.account_id),
        "default_level": crate::rewrite::default_level(&store, &state.account_id).as_str(),
        // Every host this app may talk to, and what goes there.
        "network": [
            { "host": "127.0.0.1:11434", "what": "Ollama on this Mac: transcript text, for Clean" },
            { "host": ov_polish::rewrite::ANTHROPIC_HOST, "what": "Transcript text of a take you chose to Rewrite. Never audio." },
        ],
        "hotkey": "⌥Space",
        "account_name": store.get_account(&state.account_id).map(|a| a.display_name).unwrap_or_default(),
    }))
}

/// Discard the take being captured (the HUD and tray route here too).
#[tauri::command]
pub fn ui_discard_recording(app: AppHandle, restart: bool) {
    pipeline::discard_recording(app, restart);
}

/// Bring a discarded take back: transcribe it and open it in review.
#[tauri::command]
pub fn ui_recover_discarded(app: AppHandle, id: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    guard_not_live(&state, &id)?;
    pipeline::recover_discarded(app.clone(), id)
}

/// Check a setting value before it is stored; returns the normalized value.
/// The key allowlist alone is not enough: a non-numeric threshold silently
/// disables the review route, and a cloud-hosted polish model would send
/// transcript text off this Mac.
pub fn validate_setting(key: &str, value: &str) -> Result<String, String> {
    let value = value.trim();
    match key {
        "insert_threshold_secs" => match value.parse::<u32>() {
            Ok(secs) if secs <= 3600 => Ok(secs.to_string()),
            _ => Err("threshold must be a whole number of seconds (0 = always review)".into()),
        },
        "audio_retention_days" => match value.parse::<u32>() {
            Ok(days) if days <= 3650 => Ok(days.to_string()),
            _ => Err("retention must be a whole number of days (0 = keep forever)".into()),
        },
        "asr_engine" => ov_asr::EngineId::parse(value)
            .map(|_| value.to_string())
            .ok_or_else(|| format!("unknown transcription engine {value}")),
        "polish_enabled" => match value {
            "true" | "false" => Ok(value.to_string()),
            _ => Err("polish_enabled must be true or false".into()),
        },
        "polish_keepalive_min" => match value.parse::<u32>() {
            Ok(min) if (1..=240).contains(&min) => Ok(min.to_string()),
            _ => Err("keep-alive must be between 1 and 240 minutes".into()),
        },
        "polish_model" => {
            let well_formed = !value.is_empty()
                && value.len() <= 100
                && value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '/'));
            if !well_formed {
                return Err("that doesn't look like an Ollama model name".into());
            }
            // Ollama's hosted models carry a "cloud" tag and run on
            // ollama.com — transcript text would leave this Mac.
            let tag = value.rsplit_once(':').map(|(_, tag)| tag).unwrap_or("");
            if tag.to_ascii_lowercase().contains("cloud") {
                return Err(
                    "cloud-hosted models are not allowed — polish stays on this Mac".into(),
                );
            }
            Ok(value.to_string())
        }
        "default_level" => crate::rewrite::Level::parse(value)
            .map(|level| level.as_str().to_string())
            .ok_or_else(|| "the level must be as_spoken, clean or rewrite".to_string()),
        "rewrite_enabled" => match value {
            "true" | "false" => Ok(value.to_string()),
            _ => Err("rewrite_enabled must be true or false".into()),
        },
        "rewrite_model" => {
            if value.starts_with("claude-") && ov_polish::rewrite::is_valid_model_id(value) {
                Ok(value.to_string())
            } else {
                Err("that doesn't look like a Claude model id".into())
            }
        }
        other => Err(format!("unknown setting {other}")),
    }
}

#[cfg(test)]
mod setting_tests {
    use super::validate_setting;

    #[test]
    fn well_formed_values_are_accepted_and_normalized() {
        assert_eq!(
            validate_setting("insert_threshold_secs", " 45 ").unwrap(),
            "45"
        );
        assert_eq!(validate_setting("insert_threshold_secs", "0").unwrap(), "0");
        assert_eq!(
            validate_setting("audio_retention_days", "365").unwrap(),
            "365"
        );
        assert_eq!(
            validate_setting("polish_enabled", "false").unwrap(),
            "false"
        );
        assert_eq!(
            validate_setting("polish_keepalive_min", "60").unwrap(),
            "60"
        );
        assert!(validate_setting("asr_engine", "whisper-large-v3-turbo-q5").is_ok());
        for model in [
            "qwen3:4b-instruct",
            "gemma3:12b",
            "hf.co/org/model-GGUF:Q4_K_M",
        ] {
            assert_eq!(validate_setting("polish_model", model).unwrap(), model);
        }
    }

    #[test]
    fn the_level_and_the_rewrite_switch_take_only_their_own_values() {
        for level in ["as_spoken", "clean", "rewrite"] {
            assert_eq!(validate_setting("default_level", level).unwrap(), level);
        }
        assert!(validate_setting("default_level", "polished").is_err());
        assert_eq!(
            validate_setting("rewrite_enabled", "false").unwrap(),
            "false"
        );
        assert!(validate_setting("rewrite_enabled", "off").is_err());
    }

    #[test]
    fn the_rewrite_model_must_be_a_claude_model_id() {
        assert_eq!(
            validate_setting("rewrite_model", " claude-opus-5-5 ").unwrap(),
            "claude-opus-5-5"
        );
        for bad in [
            "",
            "gpt-5",
            "claude opus",
            "claude-opus/../x",
            "https://example.com",
        ] {
            assert!(validate_setting("rewrite_model", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn values_that_would_break_routing_are_rejected() {
        for bad in ["NaN", "inf", "-1", "45.5", "", "always"] {
            assert!(
                validate_setting("insert_threshold_secs", bad).is_err(),
                "{bad}"
            );
        }
        assert!(validate_setting("polish_keepalive_min", "0").is_err());
        assert!(validate_setting("polish_enabled", "yes").is_err());
        assert!(validate_setting("asr_engine", "whisper-huge").is_err());
    }

    #[test]
    fn cloud_and_malformed_polish_models_are_rejected() {
        for bad in [
            "gpt-oss:120b-cloud",
            "qwen3-coder:480b-CLOUD",
            "glm-4.6:cloud",
            "",
            "model name with spaces",
            "model;rm -rf",
        ] {
            assert!(validate_setting("polish_model", bad).is_err(), "{bad}");
        }
    }
}

#[tauri::command]
pub fn ui_set_setting(app: AppHandle, key: String, value: String) -> Result<(), String> {
    const ALLOWED: [&str; 9] = [
        "default_level",
        "rewrite_enabled",
        "rewrite_model",
        "insert_threshold_secs",
        "audio_retention_days",
        "asr_engine",
        "polish_enabled",
        "polish_model",
        "polish_keepalive_min",
    ];
    if !ALLOWED.contains(&key.as_str()) {
        return Err(format!("unknown setting {key}"));
    }
    let value = validate_setting(&key, &value)?;
    let state = app.state::<AppState>();
    let store = state.store.lock_safe();
    store
        .set_setting(&state.account_id, &key, &value)
        .map_err(|e| e.to_string())?;
    for (also, to) in settings_implied_by(&key, &value) {
        let _ = store.set_setting(&state.account_id, also, to);
    }
    if key == "asr_engine" || key == "polish_model" || key == "polish_keepalive_min" {
        let _ = app.emit("ov://notice", "Model change applies on next launch");
    }
    Ok(())
}

#[tauri::command]
pub fn ui_dictionary(app: AppHandle) -> Result<Vec<String>, String> {
    let state = app.state::<AppState>();
    let store = state.store.lock_safe();
    store
        .dictionary(&state.account_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn ui_dictionary_add(app: AppHandle, phrase: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let store = state.store.lock_safe();
    store
        .add_dictionary_entry(&state.account_id, &phrase)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn ui_dictionary_remove(app: AppHandle, phrase: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let store = state.store.lock_safe();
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
    let target = state.review_target.lock_safe().clone();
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

#[cfg(test)]
mod list_reach_tests {
    use super::{list_rows, rows_to_reach};
    use ov_store::{RecordingStatus, Store};

    /// A store with takes "t0".."tN", t0 the oldest, one second apart.
    fn store_with_takes(n: u64) -> (Store, String) {
        let store = Store::open_in_memory().unwrap();
        let account = store.create_account("Me").unwrap().id;
        for i in 0..n {
            let id = format!("t{i}");
            store
                .insert_recording(&id, &account, "/tmp/x", 1_000 * (i + 1), None)
                .unwrap();
            store
                .finish_recording(
                    &account,
                    &id,
                    1_000 * (i + 1) + 500,
                    0.5,
                    false,
                    RecordingStatus::Done,
                )
                .unwrap();
        }
        (store, account)
    }

    fn ids(rows: &[super::RecordingRow]) -> Vec<&str> {
        rows.iter().map(|r| r.id.as_str()).collect()
    }

    /// A discarded take must stay reachable for its whole day of grace,
    /// however many takes have been made since: the Discarded view is never
    /// cut to the newest few.
    #[test]
    fn a_discarded_take_is_listed_however_many_takes_came_after_it() {
        let (store, account) = store_with_takes(40);
        crate::discard::mark(&store, &account, "t1", 5).unwrap();
        // A page of 10: the discard is 38 takes down, far outside it.
        let discarded = list_rows(&store, &account, None, 10, true, None).unwrap();
        assert_eq!(ids(&discarded), ["t1"]);
        // And it is not in the kept list at any depth.
        let kept = list_rows(&store, &account, None, 100, false, None).unwrap();
        assert_eq!(kept.len(), 39);
        assert!(!ids(&kept).contains(&"t1"));
    }

    /// Discards inside a page must not shorten it: a short page reads as
    /// "that was everything" and would hide the takes after it.
    #[test]
    fn a_page_of_kept_takes_is_full_even_with_discards_inside_it() {
        let (store, account) = store_with_takes(40);
        for id in ["t39", "t37", "t30"] {
            crate::discard::mark(&store, &account, id, 5).unwrap();
        }
        let page = list_rows(&store, &account, None, 10, false, None).unwrap();
        assert_eq!(page.len(), 10);
        assert_eq!(page[0].id, "t38");
        // Reaching back to a time counts kept takes only: t20 started at
        // 21 000 ms, and 17 kept takes started at or after it.
        let reached = list_rows(&store, &account, None, 10, false, Some(21_000)).unwrap();
        assert_eq!(reached.len(), 17);
        assert_eq!(reached.last().unwrap().id, "t20");
    }

    /// Jumping to a day asks for every take back to that day, never fewer
    /// than a normal screenful.
    #[test]
    fn the_list_reaches_back_to_the_day_asked_for() {
        // Newest first.
        let times = [900, 800, 700, 600, 500, 400];
        assert_eq!(rows_to_reach(&times, 3, None), 3);
        // Back to 500: five takes started at or after it.
        assert_eq!(rows_to_reach(&times, 3, Some(500)), 5);
        // A day that the screenful already covers changes nothing.
        assert_eq!(rows_to_reach(&times, 3, Some(800)), 3);
        // Earlier than everything: all of them.
        assert_eq!(rows_to_reach(&times, 3, Some(0)), 6);
        assert_eq!(rows_to_reach(&[], 3, Some(0)), 3);
    }
}

#[cfg(test)]
mod implied_setting_tests {
    use super::settings_implied_by;

    /// Only asking for Clean switches the local clean-up on. Picking As
    /// spoken or Rewrite must not quietly undo an earlier "off".
    #[test]
    fn only_choosing_clean_turns_the_clean_up_on() {
        assert_eq!(
            settings_implied_by("default_level", "clean"),
            vec![("polish_enabled", "true")]
        );
        assert!(settings_implied_by("default_level", "as_spoken").is_empty());
        assert!(settings_implied_by("default_level", "rewrite").is_empty());
        assert!(settings_implied_by("rewrite_enabled", "true").is_empty());
    }
}

#[cfg(test)]
mod offer_tests {
    use super::offers_for;
    use ov_store::Store;

    fn mined(heard: &str, meant: &str) -> ov_asr::MinedRule {
        ov_asr::MinedRule {
            heard: heard.into(),
            meant: meant.into(),
        }
    }

    /// Fixing a product name in the sheet offers "Always" for that fix, and
    /// only while it is still an open suggestion.
    #[test]
    fn a_word_fix_is_offered_until_it_is_answered() {
        let store = Store::open_in_memory().unwrap();
        let account = store.ensure_default_account().unwrap().id;
        let rules = ov_asr::mine_corrections(
            "we shipped it with cloud code yesterday",
            "we shipped it with Claude Code yesterday",
        );
        assert!(!rules.is_empty(), "the edit is a word fix");
        for rule in &rules {
            store
                .upsert_correction(&account, &rule.heard, &rule.meant)
                .unwrap();
        }
        let offered = offers_for(&rules, store.list_corrections(&account, None).unwrap());
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].meant, "Claude Code");
        assert_eq!(offered[0].status, "suggested");

        // "Always": approved, so it is not offered again.
        store
            .set_correction_status(
                &account,
                &offered[0].id,
                ov_store::CorrectionStatus::Approved,
            )
            .unwrap();
        assert!(offers_for(&rules, store.list_corrections(&account, None).unwrap()).is_empty());
    }

    #[test]
    fn fixes_from_other_edits_are_not_offered() {
        let store = Store::open_in_memory().unwrap();
        let account = store.ensure_default_account().unwrap().id;
        store
            .upsert_correction(&account, "only voice", "OnlyVoice")
            .unwrap();
        let this_edit = [mined("cloud code", "Claude Code")];
        assert!(offers_for(&this_edit, store.list_corrections(&account, None).unwrap()).is_empty());
    }
}
