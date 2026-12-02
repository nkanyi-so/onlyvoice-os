//! The dictation pipeline: start → capture events → stop → transcribe →
//! route (insert at cursor / clipboard). Every failure path preserves audio
//! and tells the user; nothing here can lose a recording.
//!
//! Split by concern:
//! - [`lifecycle`]: a take from keypress to stop — start, pause, discard,
//!   restart, stop.
//! - [`delivery`]: a finished session to text in the right place —
//!   transcribe, route, polish, insert.
//! - [`housekeeping`]: what runs at launch and in the background — recovery,
//!   reconciliation, discard purge, retention.

mod delivery;
mod housekeeping;
mod lifecycle;

use tauri::{AppHandle, Manager};

use crate::state::{AppState, EngineSlot};

pub(crate) use delivery::{fallback_note, polish_enabled, rewrite_and_store};
pub use delivery::{process_session, store_polish_public};
pub use housekeeping::{purge_expired_discards, recover_on_launch};
pub use lifecycle::{
    discard_recording, recover_discarded, start_recording, stop_and_process, stop_for_quit,
    toggle_pause, Stop,
};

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

// ── commands (frontend) ────────────────────────────────────────────────────

#[tauri::command]
pub fn cmd_start(app: AppHandle) {
    start_recording(app, false);
}

#[tauri::command]
pub fn cmd_stop(app: AppHandle) {
    stop_and_process(app, Stop::Normal);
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
