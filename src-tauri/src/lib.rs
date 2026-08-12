//! OnlyVoice shell: menu-bar app wiring capture → ASR → insertion.
//!
//! Responsibilities: global hotkey (⌥Space hold-to-talk / tap-to-toggle),
//! recorder lifecycle + event forwarding, the transcription pipeline,
//! adaptive insert-vs-clipboard routing (DECISIONS #8), sleep → clean stop
//! (VERIFY §1), launch-time recovery, and store bookkeeping.
//!
//! Invariants enforced here (CLAUDE.md): audio is never lost — every exit
//! path preserves the session; and no audio byte leaves the machine — this
//! crate performs no network I/O at all.

mod pipeline;
mod state;
mod ui;

use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use state::AppState;

const HOTKEY: &str = "alt+space";
/// Same gesture with ⇧ held: the stop routes to the review window.
const FORCE_REVIEW_HOTKEY: &str = "shift+alt+space";
/// A press-release shorter than this is a tap (toggle mode); longer is
/// hold-to-talk (release stops).
const HOLD_THRESHOLD_MS: u128 = 600;

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    let state = app.state::<AppState>();
                    // ⇧⌥Space is the "force review" variant (VERIFY §4).
                    let forced = shortcut
                        .mods
                        .contains(tauri_plugin_global_shortcut::Modifiers::SHIFT);
                    match event.state() {
                        ShortcutState::Pressed => {
                            if state.is_recording() {
                                // Tap-toggle: a second press stops.
                                pipeline::stop_and_process(app.clone(), forced);
                            } else {
                                pipeline::start_recording(app.clone());
                            }
                        }
                        ShortcutState::Released => {
                            // Hold-to-talk: releasing after a real hold stops.
                            if state.is_recording()
                                && state.press_elapsed_ms() > HOLD_THRESHOLD_MS
                            {
                                pipeline::stop_and_process(app.clone(), forced);
                            }
                        }
                    }
                })
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            pipeline::cmd_start,
            pipeline::cmd_stop,
            pipeline::cmd_status,
            ui::ui_list_recordings,
            ui::ui_recording_detail,
            ui::ui_save_transcript_edit,
            ui::ui_save_polish_edit,
            ui::ui_run_action,
            ui::ui_repolish,
            ui::ui_corrections,
            ui::ui_set_correction,
            ui::ui_learn_from_history,
            ui::ui_delete_recording,
            ui::ui_retranscribe,
            ui::ui_retry,
            ui::ui_get_settings,
            ui::ui_set_setting,
            ui::ui_dictionary,
            ui::ui_dictionary_add,
            ui::ui_dictionary_remove,
            ui::ui_copy,
            ui::ui_review_insert,
            ui::ui_hud_interactive
        ])
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let state = AppState::init(app.handle().clone())?;
            app.manage(state);

            // Ask for the Accessibility permission up front (one prompt);
            // insertion degrades to clipboard until granted.
            if !ov_mac::accessibility_trusted() {
                ov_mac::prompt_accessibility();
            }

            // Sleep → clean stop, audio preserved (VERIFY §1 "Sleep").
            let sleep_handle = app.handle().clone();
            let observer = ov_mac::SleepObserver::register(move || {
                let h = sleep_handle.clone();
                std::thread::spawn(move || {
                    // try_state: never panic in a background thread if this
                    // races app teardown.
                    let Some(state) = h.try_state::<AppState>() else {
                        return;
                    };
                    if state.is_recording() {
                        pipeline::stop_and_process(h.clone(), false);
                        let _ = h.emit("ov://notice", "Recording stopped for sleep — audio saved");
                    }
                });
            });
            app.state::<AppState>().hold_sleep_observer(observer);

            // Recover any sessions a crash left behind, then transcribe them.
            pipeline::recover_on_launch(app.handle().clone());

            // Warm the polish model so the first dictation never pays the
            // cold ~2.5GB load (best-effort; absence degrades to raw).
            let warm_handle = app.handle().clone();
            std::thread::spawn(move || {
                if let Some(state) = warm_handle.try_state::<AppState>() {
                    if state.polish.available() && state.polish.warm() {
                        let _ = warm_handle.emit("ov://notice", "Polish model ready");
                    }
                }
            });

            // Tray.
            let start = MenuItemBuilder::with_id("toggle", "Start dictation\t⌥Space").build(app)?;
            let history = MenuItemBuilder::with_id("history", "History…").build(app)?;
            let settings = MenuItemBuilder::with_id("settings", "Settings…").build(app)?;
            let quit = MenuItemBuilder::with_id("quit", "Quit OnlyVoice").build(app)?;
            let menu = MenuBuilder::new(app)
                .item(&start)
                .separator()
                .item(&history)
                .item(&settings)
                .separator()
                .item(&quit)
                .build()?;
            TrayIconBuilder::with_id("main")
                .icon(app.default_window_icon().unwrap().clone())
                .menu(&menu)
                .show_menu_on_left_click(true)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "toggle" => {
                        if app.state::<AppState>().is_recording() {
                            pipeline::stop_and_process(app.clone(), false);
                        } else {
                            pipeline::start_recording(app.clone());
                        }
                    }
                    "history" | "settings" => {
                        let view = event.id().as_ref().to_string();
                        let _ = app.emit("ov://open-view", view);
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                    "quit" => {
                        // Synchronous stop: the session is finalized on disk
                        // before exit; transcription resumes next launch via
                        // reconciliation. Never exit with a live recording.
                        pipeline::stop_for_quit(app);
                        app.exit(0);
                    }
                    _ => {}
                })
                .build(app)?;

            app.global_shortcut().register(HOTKEY)?;
            app.global_shortcut().register(FORCE_REVIEW_HOTKEY)?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running OnlyVoice");
}
