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

mod discard;
mod demo;
mod pipeline;
mod rewrite;
mod state;
mod sync;
mod ui;

use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use state::AppState;

const HOTKEY: &str = "alt+space";
/// Same gesture with ⇧ held: that one take is a Rewrite.
const REWRITE_HOTKEY: &str = "shift+alt+space";
/// A press-release shorter than this is a tap (toggle mode); longer is
/// hold-to-talk (release stops).
const HOLD_THRESHOLD_MS: u128 = 600;

fn stop_kind(shifted: bool) -> pipeline::Stop {
    if shifted {
        pipeline::Stop::Shifted
    } else {
        pipeline::Stop::Normal
    }
}

pub fn run() {
    tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    // While-recording controls: Esc discards the take, ⌥⌫
                    // discards it and starts over, ⌥P pauses or resumes.
                    // Registered only while a take is live
                    // (pipeline::sync_recording_controls).
                    use tauri_plugin_global_shortcut::Code;
                    if shortcut.key == Code::KeyP {
                        if event.state() == ShortcutState::Pressed {
                            pipeline::toggle_pause(app.clone());
                        }
                        return;
                    }
                    if matches!(shortcut.key, Code::Escape | Code::Backspace) {
                        if event.state() == ShortcutState::Pressed {
                            let restart = shortcut.key == Code::Backspace;
                            pipeline::discard_recording(app.clone(), restart);
                        }
                        return;
                    }
                    let state = app.state::<AppState>();
                    // ⇧⌥Space makes this one take a Rewrite, whether ⇧ is
                    // held when the take starts or when it stops.
                    let shifted = shortcut
                        .mods
                        .contains(tauri_plugin_global_shortcut::Modifiers::SHIFT);
                    state.hotkey_down.store(
                        event.state() == ShortcutState::Pressed,
                        std::sync::atomic::Ordering::SeqCst,
                    );
                    match event.state() {
                        ShortcutState::Pressed => {
                            if state.is_recording() {
                                // Tap-toggle: a second press stops.
                                pipeline::stop_and_process(app.clone(), stop_kind(shifted));
                            } else {
                                pipeline::start_recording(app.clone(), shifted);
                            }
                        }
                        ShortcutState::Released => {
                            // Hold-to-talk: releasing after a real hold stops.
                            if state.is_recording() && state.press_elapsed_ms() > HOLD_THRESHOLD_MS
                            {
                                pipeline::stop_and_process(app.clone(), stop_kind(shifted));
                            } else if state.is_recording() {
                                // A tap: the take runs on until the hotkey
                                // is pressed again. The pill says so.
                                let _ = app.emit("ov://hands-free", ());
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
            ui::ui_take_times,
            ui::ui_recording_detail,
            ui::ui_save_transcript_edit,
            ui::ui_save_polish_edit,
            ui::ui_repolish,
            ui::ui_rewrite,
            ui::ui_rewrite_key_set,
            ui::ui_rewrite_key_clear,
            ui::ui_corrections,
            ui::ui_set_correction,
            ui::ui_learn_from_history,
            ui::ui_delete_recording,
            ui::ui_retranscribe,
            ui::ui_retry,
            ui::ui_get_settings,
            ui::ui_learn_from_edit,
            ui::ui_set_setting,
            ui::ui_dictionary,
            ui::ui_dictionary_add,
            ui::ui_dictionary_remove,
            ui::ui_copy,
            ui::ui_review_insert,
            ui::ui_hud_interactive,
            ui::ui_discard_recording,
            ui::ui_recover_discarded
        ])
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let state = AppState::init(app.handle().clone())?;
            app.manage(state);

            // Ask for the Accessibility permission up front (one prompt);
            // insertion degrades to clipboard until granted.
            if !ov_mac::accessibility_trusted() && state::demo_dir().is_none() {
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
                        pipeline::stop_and_process(h.clone(), pipeline::Stop::Normal);
                        let _ = h.emit("ov://notice", "Recording stopped for sleep — audio saved");
                    }
                });
            });
            app.state::<AppState>().hold_sleep_observer(observer);

            // Recover any sessions a crash left behind, then transcribe them.
            pipeline::recover_on_launch(app.handle().clone());

            // Discarded takes are deleted a day after the discard, whether
            // or not the app is relaunched in between.
            let purge_handle = app.handle().clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(60 * 60));
                if purge_handle.try_state::<AppState>().is_none() {
                    return;
                }
                pipeline::purge_expired_discards(&purge_handle);
            });

            // Warm the polish model so the first dictation never pays the
            // cold ~2.5GB load (best-effort; absence degrades to raw).
            let warm_handle = app.handle().clone();
            std::thread::spawn(move || {
                if let Some(state) = warm_handle.try_state::<AppState>() {
                    // Polish switched off means no request at all, warm-up
                    // included.
                    // Quietly: nobody needs to be told the model is warm.
                    if pipeline::polish_enabled(&state) && state.polish.available() {
                        let _ = state.polish.warm();
                    }
                }
            });

            // Tray.
            let start = MenuItemBuilder::with_id("toggle", "Start dictation\t⌥Space").build(app)?;
            let discard_item =
                MenuItemBuilder::with_id("discard", "Discard current recording\tEsc").build(app)?;
            let restart_item =
                MenuItemBuilder::with_id("restart", "Restart recording\t⌥⌫").build(app)?;
            let pause_item =
                MenuItemBuilder::with_id("pause", "Pause / resume recording\t⌥P").build(app)?;
            let history = MenuItemBuilder::with_id("history", "History…").build(app)?;
            let settings = MenuItemBuilder::with_id("settings", "Settings…").build(app)?;
            let quit = MenuItemBuilder::with_id("quit", "Quit OnlyVoice").build(app)?;
            let menu = MenuBuilder::new(app)
                .item(&start)
                .item(&pause_item)
                .item(&discard_item)
                .item(&restart_item)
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
                            pipeline::stop_and_process(app.clone(), pipeline::Stop::Normal);
                        } else {
                            pipeline::start_recording(app.clone(), false);
                        }
                    }
                    // No-ops when nothing is being recorded.
                    "pause" => pipeline::toggle_pause(app.clone()),
                    "discard" => pipeline::discard_recording(app.clone(), false),
                    "restart" => pipeline::discard_recording(app.clone(), true),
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

            // Closing the main window hides it. A destroyed window could not
            // be reopened from the tray's History… / Settings… items.
            if let Some(main) = app.get_webview_window("main") {
                let window = main.clone();
                main.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                });
            }

            // Another app (or a second copy of this one) may hold a hotkey.
            // That must not stop the app from opening: the menu still
            // records, and settings says what is wrong.
            let taken: Vec<&str> = [(HOTKEY, "⌥ Space"), (REWRITE_HOTKEY, "⇧ ⌥ Space")]
                .into_iter()
                .filter(|(hotkey, _)| app.global_shortcut().register(*hotkey).is_err())
                .map(|(_, name)| name)
                .collect();
            if !taken.is_empty() {
                let problem = format!(
                    "{} is in use by another app. Use the menu bar icon to record.",
                    taken.join(" and ")
                );
                if let Some(state) = app.try_state::<AppState>() {
                    *crate::sync::LockExt::lock_safe(&state.hotkey_problem) = Some(problem);
                }
            }
            demo::snapshot_then_quit_if_asked(app.handle());
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while running OnlyVoice")
        .run(|app, event| {
            // Opening the app again while it runs (Finder, Spotlight, `open`)
            // shows the window. The menu bar icon is the usual way in, but
            // on a full menu bar macOS hides it behind the notch, and then
            // there would be no way to reach the window at all.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                if let Some(w) = app.get_webview_window("main") {
                    // Only a hidden window is sent to the list of takes; one
                    // already showing (settings, say) is left as it is.
                    if !w.is_visible().unwrap_or(false) {
                        let _ = app.emit("ov://open-view", "history");
                    }
                    let _ = w.show();
                    let _ = w.set_focus();
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (app, event);
        });
}
