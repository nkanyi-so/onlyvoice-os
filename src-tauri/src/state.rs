//! Shared application state: store, engine slot, live recorder handle.

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use ov_asr::{AsrEngine, EngineId};
use ov_audio::Recorder;
use ov_polish::OllamaClient;
use ov_store::Store;
use tauri::{AppHandle, Emitter};

use crate::sync::LockExt;

/// The ASR engine's lifecycle. Transcription jobs WAIT on `Loading` (condvar)
/// instead of failing — the loader takes seconds and recovery runs at launch,
/// so "not loaded yet" must never turn into a permanently failed recording.
pub enum EngineSlot {
    Loading,
    Ready(Box<AsrEngine>),
    Failed(String),
}

pub struct AppState {
    pub store: Mutex<Store>,
    pub account_id: String,
    pub recordings_dir: PathBuf,
    pub engine: Arc<(Mutex<EngineSlot>, Condvar)>,
    /// Local polish LLM (Ollama, loopback-only). Availability is probed per
    /// use; absence degrades to raw transcripts (DECISIONS #10).
    pub polish: OllamaClient,
    pub recorder: Mutex<Option<Recorder>>,
    /// Recordings this running app is itself handling: from the moment a
    /// take starts until its row has been finished after the stop. Launch
    /// reconciliation leaves these alone. Its own small lock, never held
    /// while another lock is taken, so it can be read under the store lock
    /// without creating a lock order with `recorder`.
    in_flight: Mutex<std::collections::HashSet<String>>,
    /// When the current recording's starting keypress happened.
    pub pressed_at: Mutex<Option<Instant>>,
    /// When the current take began capturing. Differs from `pressed_at`
    /// after a restart, which keeps the original keypress (so releasing a
    /// held key still stops) but begins a new take.
    pub take_started_at: Mutex<Option<Instant>>,
    /// Whether the dictation hotkey is physically down right now.
    pub hotkey_down: std::sync::atomic::AtomicBool,
    /// When the live take was paused, if it is paused right now.
    pub paused_since: Mutex<Option<Instant>>,
    /// Set by the first discard press on a long take; a second press inside
    /// the confirmation window discards.
    pub discard_armed_at: Mutex<Option<Instant>>,
    /// Whether the while-recording shortcuts (discard, restart) are
    /// currently registered with the OS.
    pub controls_registered: Mutex<bool>,
    /// Bumped on every discard, so a stale "hide the HUD" timer from an
    /// earlier discard cannot hide a newer one.
    pub hud_discard_seq: std::sync::atomic::AtomicU64,
    /// The app the user was dictating into when the review window opened —
    /// "Insert into X" re-activates it.
    pub review_target: Mutex<Option<ov_mac::FrontmostApp>>,
    /// True while the HUD is showing its error state — suppresses the
    /// auto-hide so "Retry now" stays reachable until acted on.
    pub hud_fault: std::sync::atomic::AtomicBool,
    sleep_observer: Mutex<Option<ov_mac::SleepObserver>>,
    /// The Rewrite API key. Not read here: the Keychain is asked the first
    /// time a Rewrite is wanted or settings are opened.
    pub rewrite_key: crate::rewrite::RewriteKey,
    /// Whether the take being captured was asked to be a Rewrite.
    pub take_rewrite: crate::rewrite::TakeFlag,
    /// Set at launch when a hotkey could not be registered; settings shows it.
    pub hotkey_problem: Mutex<Option<String>>,
}

impl AppState {
    pub fn init(app: AppHandle) -> Result<Self, Box<dyn std::error::Error>> {
        let base = data_dir();
        std::fs::create_dir_all(&base)?;
        // Transcripts and recordings live under here: owner-only, rather
        // than relying on ~/Library's own permissions.
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700));
        }
        let recordings_dir = base.join("recordings");
        let models_dir = base.join("models");

        let store = Store::open(&base.join("onlyvoice.db"))?;
        // A plain database insert on first launch: nothing here touches the
        // Keychain, so launch and capture never depend on it.
        let account = store.ensure_default_account()?;

        // Load the ASR engine in the background — Whisper's Metal warmup can
        // take seconds and must never block launch or capture.
        let engine: Arc<(Mutex<EngineSlot>, Condvar)> =
            Arc::new((Mutex::new(EngineSlot::Loading), Condvar::new()));
        let engine_pair = engine.clone();
        // Default set by measurement, not assumption: Whisper turbo beat
        // Parakeet on the user's own 31-minute corpus for both accuracy on
        // product terms and speed, and it is the only engine that can use the
        // custom dictionary at all. See docs/engine-benchmark-2026-08.md.
        let engine_pref = store
            .get_setting(&account.id, "asr_engine")?
            .and_then(|s| EngineId::parse(&s))
            .unwrap_or(EngineId::WhisperLargeV3TurboQ5);
        std::thread::spawn(move || {
            let loaded = AsrEngine::load(engine_pref, &models_dir);
            let (lock, cvar) = &*engine_pair;
            match loaded {
                Ok(e) => {
                    *lock.lock_safe() = EngineSlot::Ready(Box::new(e));
                    let _ = app.emit("ov://engine", engine_pref.as_str());
                }
                Err(err) => {
                    *lock.lock_safe() = EngineSlot::Failed(err.to_string());
                    let _ = app.emit("ov://notice", format!("ASR engine unavailable: {err}"));
                }
            }
            cvar.notify_all();
        });

        let polish_model = store
            .get_setting(&account.id, "polish_model")
            .ok()
            .flatten()
            // Re-checked at load: the database can be edited outside the app,
            // and a cloud-hosted model must never be picked up from it.
            .and_then(|m| crate::ui::validate_setting("polish_model", &m).ok())
            .unwrap_or_else(|| "qwen3:4b-instruct".to_string());
        let keep_alive_min: u32 = store
            .get_setting(&account.id, "polish_keepalive_min")
            .ok()
            .flatten()
            .and_then(|v| v.parse().ok())
            .unwrap_or(30);

        Ok(Self {
            store: Mutex::new(store),
            account_id: account.id,
            recordings_dir,
            engine,
            polish: OllamaClient::new(&polish_model, keep_alive_min),
            recorder: Mutex::new(None),
            in_flight: Mutex::new(std::collections::HashSet::new()),
            pressed_at: Mutex::new(None),
            take_started_at: Mutex::new(None),
            hotkey_down: std::sync::atomic::AtomicBool::new(false),
            paused_since: Mutex::new(None),
            discard_armed_at: Mutex::new(None),
            controls_registered: Mutex::new(false),
            hud_discard_seq: std::sync::atomic::AtomicU64::new(0),
            review_target: Mutex::new(None),
            hud_fault: std::sync::atomic::AtomicBool::new(false),
            sleep_observer: Mutex::new(None),
            rewrite_key: if demo_dir().is_some() {
                // A demo never touches the Keychain or the key file.
                crate::rewrite::RewriteKey::new(Box::new(ov_mac::MemorySecrets::default()))
            } else {
                let key = crate::rewrite::RewriteKey::new(Box::new(ov_mac::Keychain));
                match std::env::var_os("HOME") {
                    Some(home) => key.with_legacy_file(
                        std::path::Path::new(&home).join(".config/onlyvoice-eval/anthropic_key"),
                    ),
                    None => key,
                }
            },
            take_rewrite: crate::rewrite::TakeFlag::default(),
            hotkey_problem: Mutex::new(None),
        })
    }

    pub fn is_recording(&self) -> bool {
        self.recorder.lock_safe().is_some()
    }

    /// Mark a recording as being handled by this running app.
    pub fn claim(&self, recording_id: &str) {
        self.in_flight.lock_safe().insert(recording_id.to_string());
    }

    /// The recording's row is finished (or its stop failed): launch
    /// reconciliation may look at it again.
    pub fn release(&self, recording_id: &str) {
        self.in_flight.lock_safe().remove(recording_id);
    }

    pub fn is_in_flight(&self, recording_id: &str) -> bool {
        self.in_flight.lock_safe().contains(recording_id)
    }

    /// Id of the recording currently being captured, if any.
    pub fn live_recording_id(&self) -> Option<String> {
        self.recorder
            .lock_safe()
            .as_ref()
            .map(|r| r.recording_id().to_string())
    }

    pub fn press_elapsed_ms(&self) -> u128 {
        self.pressed_at
            .lock_safe()
            .map(|t| t.elapsed().as_millis())
            .unwrap_or(u128::MAX)
    }

    pub fn hold_sleep_observer(&self, obs: ov_mac::SleepObserver) {
        *self.sleep_observer.lock_safe() = Some(obs);
    }
}

/// Set to a folder to run the app as a demo: it keeps its database there
/// instead of the real one, holds the Rewrite key in memory instead of the
/// Keychain, and does not ask for permissions. Used to take the README's
/// screenshots without showing anyone's real words.
pub const DEMO_DIR_VAR: &str = "ONLYVOICE_DEMO_DIR";

pub fn demo_dir() -> Option<PathBuf> {
    // Development builds only. A released app ignores the variable, so a
    // stray one can never send real recordings to a throwaway folder.
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var_os(DEMO_DIR_VAR)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn data_dir() -> PathBuf {
    if let Some(dir) = demo_dir() {
        return dir;
    }
    // NOTE: deliberately NOT "…/Application Support/OnlyVoice" — the macOS
    // filesystem is case-insensitive and that path is the same directory as
    // the retired Electron app's "onlyvoice" data dir. This app owns its own
    // conventional identifier directory.
    dirs_home()
        .join("Library")
        .join("Application Support")
        .join("com.onlyvoice.app")
}

fn dirs_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .expect("HOME is set on macOS")
}
