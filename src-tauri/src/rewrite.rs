//! The Rewrite level in the app: when it runs, where its key comes from,
//! and what happens to the result.
//!
//! Rewrite is the only thing in the app that sends anything off this Mac:
//! the transcript text of one take, to api.anthropic.com, and only when the
//! owner asks for it (⇧ with the hotkey, or the Rewrite level in the
//! window). The request itself is built and tested in `ov_polish::rewrite`.
//!
//! A rewrite is stored next to the local polish in the `polishes` table,
//! told apart by its prompt version (`rewrite-…`), so no schema change is
//! needed. One the checker rejects is stored too, with the reason, so the
//! owner can look at it; the take's text stays at Clean.

use std::sync::Mutex;

use ov_mac::SecretStore;
use ov_polish::rewrite::{is_valid_model_id, AnthropicClient, DEFAULT_REWRITE_MODEL};
use ov_store::{Polish, Store};

use crate::sync::LockExt;

/// How much the app changes the speaker's words for one take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// The transcript, untouched.
    AsSpoken,
    /// The local polish. Nothing leaves this Mac.
    Clean,
    /// Clean, plus a rewrite by the hosted model.
    Rewrite,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::AsSpoken => "as_spoken",
            Level::Clean => "clean",
            Level::Rewrite => "rewrite",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "as_spoken" => Level::AsSpoken,
            "clean" => Level::Clean,
            "rewrite" => Level::Rewrite,
            _ => return None,
        })
    }
}

/// The level one take comes out at.
///
/// `default` is the owner's standing choice. ⇧ with the hotkey picks the
/// other level for that one take: Rewrite, or Clean when Rewrite is already
/// the default. With Rewrite turned off, nothing is ever a Rewrite.
pub fn level_for_take(default: Level, shifted: bool, rewrite_on: bool) -> Level {
    let wanted = match (shifted, default) {
        (false, level) => level,
        (true, Level::Rewrite) => Level::Clean,
        (true, _) => Level::Rewrite,
    };
    if wanted == Level::Rewrite && !rewrite_on {
        return if default == Level::Rewrite {
            Level::Clean
        } else {
            default
        };
    }
    wanted
}

/// The owner's standing level. Before this setting existed there was only
/// "polish on or off"; a stored "off" reads as As spoken.
pub fn default_level(store: &Store, account_id: &str) -> Level {
    let get = |key: &str| store.get_setting(account_id, key).ok().flatten();
    if let Some(level) = get("default_level").and_then(|v| Level::parse(&v)) {
        return level;
    }
    if get("polish_enabled").as_deref() == Some("false") {
        Level::AsSpoken
    } else {
        Level::Clean
    }
}

/// Whether the Rewrite level is turned on at all (it is, unless the owner
/// turned it off in settings). Says nothing about whether a key is saved.
pub fn rewrite_enabled(store: &Store, account_id: &str) -> bool {
    store
        .get_setting(account_id, "rewrite_enabled")
        .ok()
        .flatten()
        .as_deref()
        != Some("false")
}

/// Whether the take being captured right now was started or stopped with
/// ⇧, which asks for the other level for that one take (see
/// [`level_for_take`]).
///
/// That can make a take a Rewrite, which sends text off this Mac, so it
/// must never carry from one take into the next. Every start sets it, whatever started the take, and
/// every way a take ends clears it.
#[derive(Debug, Default)]
pub struct TakeFlag(std::sync::atomic::AtomicBool);

impl TakeFlag {
    /// A take has started. Called for every start, so a take that was not
    /// asked to be a Rewrite always overwrites whatever was there.
    pub fn begin(&self, rewrite: bool) {
        self.0.store(rewrite, std::sync::atomic::Ordering::SeqCst);
    }

    /// The take was stopped: read the answer and clear it.
    pub fn finish(&self) -> bool {
        self.0.swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    /// The take was thrown away, or never started.
    pub fn abandon(&self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Polish rows whose prompt version starts with this are rewrites.
const REWRITE_VERSION_PREFIX: &str = "rewrite-";

pub fn is_rewrite(polish: &Polish) -> bool {
    polish.prompt_version.starts_with(REWRITE_VERSION_PREFIX)
}

/// The newest local polish and the newest rewrite among a transcript's
/// polish rows (oldest first, as the store returns them).
pub fn split_levels(polishes: Vec<Polish>) -> (Option<Polish>, Option<Polish>) {
    let (mut clean, mut rewrite) = (None, None);
    for p in polishes {
        if is_rewrite(&p) {
            rewrite = Some(p);
        } else {
            clean = Some(p);
        }
    }
    (clean, rewrite)
}

/// The key, read from the Keychain the first time it is needed and
/// remembered for the life of the process.
pub struct RewriteKey {
    secrets: Box<dyn SecretStore>,
    /// A key file from before the key lived in the Keychain. Read once,
    /// moved into the Keychain, then deleted.
    legacy_file: Option<std::path::PathBuf>,
    /// `None` = not looked up yet. `Some(None)` = looked up, no key.
    cached: Mutex<Option<Option<String>>>,
}

impl RewriteKey {
    pub fn new(secrets: Box<dyn SecretStore>) -> Self {
        Self {
            secrets,
            legacy_file: None,
            cached: Mutex::new(None),
        }
    }

    /// Also look for the key in `path` (the file the December 2026 polish
    /// comparison used) when the Keychain has none.
    pub fn with_legacy_file(mut self, path: std::path::PathBuf) -> Self {
        self.legacy_file = Some(path);
        self
    }

    /// The Keychain already holds the key. If the old file is still there
    /// with that same key (an earlier delete failed), delete it now.
    fn remove_leftover_file(&self, key: &str) {
        let Some(path) = self.legacy_file.as_ref() else {
            return;
        };
        if std::fs::read_to_string(path).is_ok_and(|text| text.trim() == key) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Move a key left in the legacy file into the Keychain. The file is
    /// deleted only after the Keychain has handed the same key back.
    fn import_legacy_file(&self) -> Option<String> {
        let path = self.legacy_file.as_ref()?;
        let key = std::fs::read_to_string(path).ok()?.trim().to_string();
        if !looks_like_a_key(&key) {
            return None;
        }
        self.secrets.set(&key).ok()?;
        if self.secrets.get().ok().flatten().as_deref() != Some(key.as_str()) {
            return None;
        }
        let _ = std::fs::remove_file(path);
        Some(key)
    }

    /// The key, if there is one. A Keychain error counts as "no key":
    /// Rewrite is then unavailable and Clean is used. It never panics and
    /// never blocks anything but the Rewrite that asked.
    pub fn get(&self) -> Option<String> {
        if let Some(known) = self.cached.lock_safe().clone() {
            return known;
        }
        // The Keychain may show a prompt; no lock is held while it does.
        // That means a `set` or `clear` can finish first; its answer is
        // newer than this read and must win.
        let found = match self.secrets.get() {
            Ok(Some(key)) => {
                self.remove_leftover_file(&key);
                Some(key)
            }
            Ok(None) => self.import_legacy_file(),
            // A Keychain that cannot be read is not a reason to touch the file.
            Err(_) => None,
        };
        let mut cached = self.cached.lock_safe();
        if let Some(newer) = cached.clone() {
            return newer;
        }
        *cached = Some(found.clone());
        found
    }

    pub fn is_present(&self) -> bool {
        self.get().is_some()
    }

    /// Whether a key is saved, as far as this run already knows, without
    /// touching the Keychain. `None` until something has had reason to
    /// read it (a Rewrite, or settings being opened).
    pub fn known_present(&self) -> Option<bool> {
        self.cached.lock_safe().as_ref().map(Option::is_some)
    }

    pub fn set(&self, key: &str) -> Result<(), String> {
        let key = key.trim();
        if !looks_like_a_key(key) {
            return Err("that doesn't look like an Anthropic API key".into());
        }
        self.secrets
            .set(key)
            .map_err(|e| format!("couldn't save the key: {e}"))?;
        *self.cached.lock_safe() = Some(Some(key.to_string()));
        Ok(())
    }

    pub fn clear(&self) -> Result<(), String> {
        self.secrets
            .delete()
            .map_err(|e| format!("couldn't remove the key: {e}"))?;
        *self.cached.lock_safe() = Some(None);
        Ok(())
    }
}

/// Shape only: printable, no spaces, a plausible length. The API decides
/// whether it is valid.
fn looks_like_a_key(key: &str) -> bool {
    (20..=300).contains(&key.len()) && key.chars().all(|c| c.is_ascii_graphic())
}

/// The model to rewrite with: the stored setting when it is well formed,
/// else the default.
pub fn model_setting(store: &Store, account_id: &str) -> String {
    store
        .get_setting(account_id, "rewrite_model")
        .ok()
        .flatten()
        .filter(|m| is_valid_model_id(m))
        .unwrap_or_else(|| DEFAULT_REWRITE_MODEL.to_string())
}

/// How a rewrite attempt ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attempt {
    /// The rewrite passed the checker; this is its text.
    Used(String),
    /// The checker rejected it. It is stored for viewing; the reason is the
    /// human-readable issue list. Clean is the take's text.
    SetAside(String),
    /// Nothing was sent or nothing came back (no key, offline, refused).
    Unavailable(String),
}

impl Attempt {
    pub fn status(&self) -> &'static str {
        match self {
            Attempt::Used(_) => "used",
            Attempt::SetAside(_) => "set_aside",
            Attempt::Unavailable(_) => "unavailable",
        }
    }
}

/// The takes whose text has been sent for a rewrite, as one JSON list of
/// recording ids in the account's settings (the same way discards are
/// kept: no new column, so no change to the database's shape).
const SENT_KEY: &str = "rewrite_sent_recordings";

type SentSet = std::collections::BTreeSet<String>;

/// The stored set. An error means it could not be read or made sense of;
/// callers must not treat that as "nothing was sent".
fn sent_set(store: &Store, account_id: &str) -> Result<SentSet, String> {
    match store
        .get_setting(account_id, SENT_KEY)
        .map_err(|e| e.to_string())?
    {
        None => Ok(SentSet::new()),
        Some(json) => serde_json::from_str(&json)
            .map_err(|_| "the record of sent takes can't be read".to_string()),
    }
}

fn save_sent(store: &Store, account_id: &str, sent: &SentSet) -> Result<(), String> {
    let json = serde_json::to_string(sent).map_err(|e| e.to_string())?;
    store
        .set_setting(account_id, SENT_KEY, &json)
        .map_err(|e| e.to_string())
}

/// Record that this take's text is about to be sent to the rewrite
/// service. An error means the record could not be made, and the caller
/// must then not send: text never leaves without the take saying so.
/// A record that can't be read is never overwritten.
pub fn mark_sent(store: &Store, account_id: &str, recording_id: &str) -> Result<(), String> {
    let mut sent = sent_set(store, account_id)?;
    if sent.insert(recording_id.to_string()) {
        save_sent(store, account_id, &sent)?;
    }
    Ok(())
}

/// Whether this take's text has ever been sent for a rewrite, whatever
/// became of the request. If the record can't be read the answer is yes:
/// the window must not claim "everything on this Mac" on a guess.
pub fn was_sent(store: &Store, account_id: &str, recording_id: &str) -> bool {
    match sent_set(store, account_id) {
        Ok(sent) => sent.contains(recording_id),
        Err(_) => true,
    }
}

/// What the window's trust line goes by: the mark, or a stored rewrite
/// (which proves a send for takes from before the mark existed).
pub fn shows_as_sent(
    store: &Store,
    account_id: &str,
    recording_id: &str,
    has_stored_rewrite: bool,
) -> bool {
    has_stored_rewrite || was_sent(store, account_id, recording_id)
}

/// Drop the mark for a take that has been deleted.
pub fn forget_sent(store: &Store, account_id: &str, recording_id: &str) {
    if let Ok(mut sent) = sent_set(store, account_id) {
        if sent.remove(recording_id) {
            let _ = save_sent(store, account_id, &sent);
        }
    }
}

/// The whole of a rewrite as the app does it: mark the take as sent, send
/// its text, store what comes back. `on_marked` runs once the mark is
/// written and before the request leaves, so the window can say "sent"
/// while the request is still out. No lock is held while it is.
#[allow(clippy::too_many_arguments)]
pub fn send_and_store(
    store: &Mutex<Store>,
    account_id: &str,
    recording_id: &str,
    transcript_id: Option<&str>,
    client: Option<&AnthropicClient>,
    text: &str,
    describe_issues: impl Fn(&[ov_polish::PolishIssue]) -> String,
    on_marked: impl FnOnce(),
) -> Attempt {
    attempt(
        client,
        text,
        describe_issues,
        || {
            mark_sent(&store.lock_safe(), account_id, recording_id)?;
            on_marked();
            Ok(())
        },
        |outcome, issues| {
            let Some(tid) = transcript_id else { return };
            let _ = store.lock_safe().insert_polish(
                account_id,
                tid,
                outcome.prompt_version,
                &outcome.model,
                &outcome.text,
                issues,
                Some(outcome.latency_ms),
            );
        },
    )
}

/// The level a take really comes out at: with the local clean-up switched
/// off there is no Clean to give, so a take that would be Clean is As
/// spoken, and the pill says so.
pub fn without_clean_if_off(level: Level, clean_on: bool) -> Level {
    if level == Level::Clean && !clean_on {
        Level::AsSpoken
    } else {
        level
    }
}

/// Whether the local clean-up is on (it is, unless an earlier version's
/// switch left it off).
pub fn clean_enabled(store: &Store, account_id: &str) -> bool {
    store
        .get_setting(account_id, "polish_enabled")
        .ok()
        .flatten()
        .as_deref()
        != Some("false")
}

/// Send `text` for a rewrite and store what comes back against
/// `transcript_id`. `client` is `None` when there is no key.
///
/// `store_row` receives (prompt version, model, text, issues, latency) and
/// is how the result reaches the database; passing it in keeps this
/// function free of locks while the network call runs.
///
/// `about_to_send` runs once, immediately before the request leaves, and
/// only if one does. It is how the take is marked as having sent its text
/// (see [`send_and_store`]): before the request, so the mark holds whether
/// the reply is used, set aside, fails, times out, or never comes. If it
/// fails, nothing is sent.
pub fn attempt(
    client: Option<&AnthropicClient>,
    text: &str,
    describe_issues: impl Fn(&[ov_polish::PolishIssue]) -> String,
    about_to_send: impl FnOnce() -> Result<(), String>,
    store_row: impl FnOnce(&ov_polish::RewriteOutcome, Option<&str>),
) -> Attempt {
    let Some(client) = client else {
        return Attempt::Unavailable("Rewrite needs an API key (Settings)".into());
    };
    if text.trim().is_empty() {
        return Attempt::Unavailable("nothing to rewrite".into());
    }
    if let Err(why) = about_to_send() {
        return Attempt::Unavailable(format!("Rewrite not sent ({why})"));
    }
    match ov_polish::rewrite(client, text) {
        Ok(outcome) if outcome.issues.is_empty() => {
            store_row(&outcome, None);
            Attempt::Used(outcome.text)
        }
        Ok(outcome) => {
            let reason = describe_issues(&outcome.issues);
            store_row(&outcome, Some(&reason));
            Attempt::SetAside(reason)
        }
        // The error type is shared with the local polish, whose wording
        // names Ollama; say what happened to the rewrite instead.
        Err(e) => Attempt::Unavailable(match e {
            ov_polish::PolishError::Unavailable(_) => {
                "Rewrite unavailable (couldn't reach the rewrite service)".to_string()
            }
            ov_polish::PolishError::Model(why) => format!("Rewrite unavailable ({why})"),
            ov_polish::PolishError::Empty => "Rewrite unavailable (empty reply)".to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ov_mac::MemorySecrets;
    use std::cell::RefCell;
    use std::io::{Read, Write};

    fn polish_row(version: &str, text: &str) -> Polish {
        Polish {
            id: format!("id-{text}"),
            transcript_id: "t".into(),
            prompt_version: version.into(),
            model: "m".into(),
            text: text.into(),
            edited_text: None,
            gate_issues: None,
            latency_ms: None,
            created_at_ms: 0,
        }
    }

    #[test]
    fn clean_and_rewrite_rows_are_told_apart_by_prompt_version() {
        let rows = vec![
            polish_row("v5-lists-fillers-2026-11", "clean one"),
            polish_row("rewrite-v1-2026-12", "rewrite one"),
            polish_row("v5-lists-fillers-2026-11", "clean two"),
        ];
        let (clean, rewrite) = split_levels(rows);
        assert_eq!(clean.unwrap().text, "clean two", "the newest local polish");
        assert_eq!(rewrite.unwrap().text, "rewrite one");
        let (clean, rewrite) = split_levels(vec![polish_row("v3", "only clean")]);
        assert!(clean.is_some() && rewrite.is_none());
        assert!(ov_polish::REWRITE_PROMPT_VERSION.starts_with(REWRITE_VERSION_PREFIX));
        assert!(!ov_polish::POLISH_PROMPT_VERSION.starts_with(REWRITE_VERSION_PREFIX));
    }

    #[test]
    fn shift_picks_the_other_level_for_one_take() {
        use Level::*;
        // No ⇧: the standing choice.
        assert_eq!(level_for_take(AsSpoken, false, true), AsSpoken);
        assert_eq!(level_for_take(Clean, false, true), Clean);
        assert_eq!(level_for_take(Rewrite, false, true), Rewrite);
        // ⇧: Rewrite, or Clean when Rewrite is the standing choice.
        assert_eq!(level_for_take(AsSpoken, true, true), Rewrite);
        assert_eq!(level_for_take(Clean, true, true), Rewrite);
        assert_eq!(level_for_take(Rewrite, true, true), Clean);
        // Rewrite turned off: nothing is ever sent.
        for default in [AsSpoken, Clean, Rewrite] {
            for shifted in [false, true] {
                assert_ne!(level_for_take(default, shifted, false), Rewrite);
            }
        }
        assert_eq!(level_for_take(AsSpoken, true, false), AsSpoken);
        assert_eq!(level_for_take(Rewrite, false, false), Clean);
    }

    #[test]
    fn the_standing_level_defaults_to_clean_and_honours_the_old_polish_switch() {
        let store = Store::open_in_memory().unwrap();
        let account = store.ensure_default_account().unwrap().id;
        assert_eq!(default_level(&store, &account), Level::Clean);
        assert!(rewrite_enabled(&store, &account));
        store
            .set_setting(&account, "polish_enabled", "false")
            .unwrap();
        assert_eq!(default_level(&store, &account), Level::AsSpoken);
        store
            .set_setting(&account, "default_level", "rewrite")
            .unwrap();
        assert_eq!(default_level(&store, &account), Level::Rewrite);
        store
            .set_setting(&account, "rewrite_enabled", "false")
            .unwrap();
        assert!(!rewrite_enabled(&store, &account));
        for level in [Level::AsSpoken, Level::Clean, Level::Rewrite] {
            assert_eq!(Level::parse(level.as_str()), Some(level));
        }
    }

    /// The leak the flag exists to prevent: ⇧ start, discard, then a start
    /// that did not ask for a Rewrite.
    #[test]
    fn a_rewrite_request_never_carries_into_the_next_take() {
        let flag = TakeFlag::default();
        flag.begin(true);
        flag.abandon(); // Esc
        flag.begin(false); // started from the menu
        assert!(!flag.finish());

        // A start that failed leaves nothing behind either.
        flag.begin(true);
        flag.abandon();
        assert!(!flag.finish());

        // Asked for, stopped, and the next plain take is not a Rewrite.
        flag.begin(true);
        assert!(flag.finish());
        assert!(!flag.finish());
        flag.begin(false);
        assert!(!flag.finish());
    }

    #[test]
    fn with_no_key_nothing_is_sent_and_clean_is_used() {
        let stored = RefCell::new(false);
        let result = attempt(
            None,
            "some dictated text",
            |_| String::new(),
            || -> Result<(), String> {
                panic!("nothing may be marked as sent when there is no key")
            },
            |_, _| {
                *stored.borrow_mut() = true;
            },
        );
        assert!(matches!(result, Attempt::Unavailable(_)));
        assert!(!*stored.borrow());
    }

    #[test]
    fn the_key_is_read_once_and_follows_set_and_clear() {
        let key = RewriteKey::new(Box::new(MemorySecrets::default()));
        assert!(!key.is_present());
        assert!(key.set("short").is_err());
        assert!(key.set("has a space in it, which no key has").is_err());
        key.set("  sk-ant-api03-abcdefghijklmnop  ").unwrap();
        assert_eq!(key.get().as_deref(), Some("sk-ant-api03-abcdefghijklmnop"));
        key.clear().unwrap();
        assert!(!key.is_present());
    }

    #[test]
    fn a_key_file_is_moved_into_the_keychain_and_then_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("anthropic_key");
        std::fs::write(&file, "sk-ant-api03-abcdefghijklmnop\n").unwrap();
        let key =
            RewriteKey::new(Box::new(MemorySecrets::default())).with_legacy_file(file.clone());
        assert_eq!(key.get().as_deref(), Some("sk-ant-api03-abcdefghijklmnop"));
        assert!(
            !file.exists(),
            "the file is deleted once the Keychain holds the key"
        );
        assert_eq!(
            key.secrets.get().unwrap().as_deref(),
            Some("sk-ant-api03-abcdefghijklmnop")
        );
    }

    #[test]
    fn a_key_file_left_behind_is_deleted_once_the_keychain_has_the_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("anthropic_key");
        std::fs::write(&file, "sk-ant-api03-abcdefghijklmnop\n").unwrap();
        let secrets = MemorySecrets::default();
        secrets.set("sk-ant-api03-abcdefghijklmnop").unwrap();
        let key = RewriteKey::new(Box::new(secrets)).with_legacy_file(file.clone());
        assert!(key.is_present());
        assert!(!file.exists());

        // A file holding some other key is not ours to delete.
        std::fs::write(&file, "sk-ant-api03-a-different-key-000").unwrap();
        let secrets = MemorySecrets::default();
        secrets.set("sk-ant-api03-abcdefghijklmnop").unwrap();
        let key = RewriteKey::new(Box::new(secrets)).with_legacy_file(file.clone());
        assert!(key.is_present());
        assert!(file.exists());
    }

    #[test]
    fn a_key_file_is_kept_when_the_keychain_cannot_take_it() {
        struct ReadOnly;
        impl SecretStore for ReadOnly {
            fn get(&self) -> ov_mac::Result<Option<String>> {
                Ok(None)
            }
            fn set(&self, _: &str) -> ov_mac::Result<()> {
                Err(ov_mac::MacError::Keychain(-61))
            }
            fn delete(&self) -> ov_mac::Result<()> {
                Ok(())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("anthropic_key");
        std::fs::write(&file, "sk-ant-api03-abcdefghijklmnop").unwrap();
        let key = RewriteKey::new(Box::new(ReadOnly)).with_legacy_file(file.clone());
        assert!(!key.is_present());
        assert!(file.exists(), "never delete the only copy");
    }

    /// A Keychain that fails must make Rewrite unavailable, never panic.
    #[test]
    fn a_failing_keychain_reads_as_no_key() {
        struct Broken;
        impl SecretStore for Broken {
            fn get(&self) -> ov_mac::Result<Option<String>> {
                Err(ov_mac::MacError::Keychain(-25308))
            }
            fn set(&self, _: &str) -> ov_mac::Result<()> {
                Err(ov_mac::MacError::Keychain(-25308))
            }
            fn delete(&self) -> ov_mac::Result<()> {
                Err(ov_mac::MacError::Keychain(-25308))
            }
        }
        let key = RewriteKey::new(Box::new(Broken));
        assert!(!key.is_present());
        assert!(key.set("sk-ant-api03-abcdefghijklmnop").is_err());
        assert!(!key.is_present());
    }

    /// A one-shot stand-in for the API on loopback.
    fn fake_api(reply_text: &'static str) -> (String, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            // Read the whole request before answering: closing a socket
            // with unread data resets the connection under the client.
            let _ = conn.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut request = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                let n = conn.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
                let Some(head_end) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let head = String::from_utf8_lossy(&request[..head_end]).to_lowercase();
                let len: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(0);
                if request.len() >= head_end + 4 + len {
                    break;
                }
            }
            let body = serde_json::json!({
                "content": [{ "type": "text", "text": reply_text }],
                "stop_reason": "end_turn",
            })
            .to_string();
            let _ = write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            );
        });
        (base, server)
    }

    const SAID: &str = "okay so um i need you to write three messages for me, one to thandi \
                        about the auth pr saying i'll review it tonight, one to the team channel \
                        saying the deploy is done, and maybe a third to mike asking about friday";

    #[test]
    fn a_rewrite_that_passes_is_used_and_stored_without_issues() {
        let (base, server) = fake_api(
            "I need you to write three messages for me:\n- One to Thandi about the auth PR, \
             saying I'll review it tonight\n- One to the team channel saying the deploy is done\n\
             - Maybe a third to Mike asking about Friday",
        );
        let client = AnthropicClient::with_base(&base, "k", DEFAULT_REWRITE_MODEL);
        let stored = RefCell::new(None);
        let result = attempt(
            Some(&client),
            SAID,
            |_| "issues".into(),
            || Ok(()),
            |o, issues| {
                *stored.borrow_mut() = Some((o.prompt_version, issues.map(str::to_string)));
            },
        );
        server.join().unwrap();
        assert!(matches!(result, Attempt::Used(ref t) if t.starts_with("I need you to write")));
        assert_eq!(
            stored.into_inner(),
            Some((ov_polish::REWRITE_PROMPT_VERSION, None))
        );
    }

    /// The mockup's case: the model wrote the messages instead of tidying
    /// the request. It is set aside, kept for viewing, and Clean stays.
    #[test]
    fn a_rewrite_that_carries_out_the_request_is_set_aside_and_kept() {
        let (base, server) = fake_api(
            "Hi Thandi, quick heads-up that the review lands this evening.\n\nTeam: everything \
             shipped successfully.\n\nHi Mike, are we still on?",
        );
        let client = AnthropicClient::with_base(&base, "k", DEFAULT_REWRITE_MODEL);
        let stored = RefCell::new(None);
        let result = attempt(
            Some(&client),
            SAID,
            |issues| format!("{} issue(s)", issues.len()),
            || Ok(()),
            |o, issues| *stored.borrow_mut() = Some((o.text.clone(), issues.map(str::to_string))),
        );
        server.join().unwrap();
        assert!(matches!(result, Attempt::SetAside(_)), "{result:?}");
        let (text, issues) = stored
            .into_inner()
            .expect("a rejected rewrite is still stored");
        assert!(text.starts_with("Hi Thandi"));
        assert!(issues.is_some());
    }

    fn shared_store() -> (std::sync::Arc<Mutex<Store>>, String) {
        let store = Store::open_in_memory().unwrap();
        let account = store.create_account("Me").unwrap().id;
        (std::sync::Arc::new(Mutex::new(store)), account)
    }

    /// The owner's rule: once a Rewrite request has been sent, the take says
    /// text was sent, whether or not anything came of it. Here the service
    /// takes the connection and hangs up without a word, so no rewrite is
    /// stored. The server itself checks, at the moment the connection
    /// arrives, that the take is already marked and that the window has
    /// already been told: the mark comes before the request, not after.
    #[test]
    fn a_take_says_sent_before_the_request_arrives_and_after_it_fails() {
        let (store, account) = shared_store();
        let told = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let server = {
            let (store, account, told) = (store.clone(), account.clone(), told.clone());
            std::thread::spawn(move || {
                let (conn, _) = listener.accept().unwrap();
                let marked = was_sent(&store.lock_safe(), &account, "take-1");
                let window_told = told.load(std::sync::atomic::Ordering::SeqCst);
                drop(conn);
                (marked, window_told)
            })
        };
        let client = AnthropicClient::with_base(&base, "k", DEFAULT_REWRITE_MODEL);
        assert!(!shows_as_sent(
            &store.lock_safe(),
            &account,
            "take-1",
            false
        ));

        let result = send_and_store(
            &store,
            &account,
            "take-1",
            None,
            Some(&client),
            SAID,
            |_| String::new(),
            || told.store(true, std::sync::atomic::Ordering::SeqCst),
        );

        let (marked_on_arrival, told_on_arrival) = server.join().unwrap();
        assert!(
            marked_on_arrival,
            "the take must be marked before the request arrives"
        );
        assert!(
            told_on_arrival,
            "the window must be told before the request arrives"
        );
        assert!(matches!(result, Attempt::Unavailable(_)), "{result:?}");
        let store = store.lock_safe();
        // No rewrite was stored, and the take still says its text was sent.
        assert!(shows_as_sent(&store, &account, "take-1", false));
        // Only that take, and only that account.
        assert!(!shows_as_sent(&store, &account, "take-2", false));
        let other = store.create_account("Other").unwrap().id;
        assert!(!shows_as_sent(&store, &other, "take-1", false));
    }

    /// The same holds for a rewrite that comes back and is set aside.
    #[test]
    fn a_take_says_sent_when_the_rewrite_is_set_aside() {
        let (store, account) = shared_store();
        let (base, server) = fake_api("Hi Thandi, the review lands this evening.");
        let client = AnthropicClient::with_base(&base, "k", DEFAULT_REWRITE_MODEL);
        let result = send_and_store(
            &store,
            &account,
            "take-1",
            None,
            Some(&client),
            SAID,
            |_| "set aside".into(),
            || {},
        );
        server.join().unwrap();
        assert!(matches!(result, Attempt::SetAside(_)), "{result:?}");
        assert!(shows_as_sent(&store.lock_safe(), &account, "take-1", false));
    }

    #[test]
    fn nothing_is_marked_when_nothing_is_sent() {
        let (store, account) = shared_store();
        // No key, and separately no words: neither sends a request.
        let client = AnthropicClient::with_base("http://127.0.0.1:9", "k", DEFAULT_REWRITE_MODEL);
        for (client, text) in [(None, SAID), (Some(&client), "   ")] {
            let result = send_and_store(
                &store,
                &account,
                "take-1",
                None,
                client,
                text,
                |_| String::new(),
                || panic!("the window must not be told of a send that did not happen"),
            );
            assert!(matches!(result, Attempt::Unavailable(_)), "{result:?}");
        }
        assert!(!shows_as_sent(
            &store.lock_safe(),
            &account,
            "take-1",
            false
        ));
    }

    /// If the take cannot be marked, its text is not sent. The record here
    /// is unreadable; the listener must never see a connection, the record
    /// must not be overwritten, and every take reads as sent rather than
    /// the window guessing "everything on this Mac".
    #[test]
    fn text_is_not_sent_when_the_take_cannot_be_marked() {
        let (store, account) = shared_store();
        store
            .lock_safe()
            .set_setting(&account, SENT_KEY, "not json")
            .unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let client = AnthropicClient::with_base(&base, "k", DEFAULT_REWRITE_MODEL);
        let result = send_and_store(
            &store,
            &account,
            "take-1",
            None,
            Some(&client),
            SAID,
            |_| String::new(),
            || panic!("nothing was marked, so nothing may be announced"),
        );
        assert!(
            matches!(result, Attempt::Unavailable(ref why) if why.starts_with("Rewrite not sent")),
            "{result:?}"
        );
        assert!(
            listener.accept().is_err(),
            "a request was sent without a mark"
        );
        let store = store.lock_safe();
        assert_eq!(
            store.get_setting(&account, SENT_KEY).unwrap().as_deref(),
            Some("not json"),
            "an unreadable record must not be overwritten"
        );
        assert!(was_sent(&store, &account, "any-take"));
    }

    #[test]
    fn a_stored_rewrite_counts_as_sent_and_deleting_a_take_drops_its_mark() {
        let (store, account) = shared_store();
        let store = store.lock_safe();
        // A take rewritten before the mark existed.
        assert!(shows_as_sent(&store, &account, "old-take", true));
        assert!(!shows_as_sent(&store, &account, "old-take", false));
        mark_sent(&store, &account, "take-1").unwrap();
        mark_sent(&store, &account, "take-2").unwrap();
        forget_sent(&store, &account, "take-1");
        assert!(!was_sent(&store, &account, "take-1"));
        assert!(was_sent(&store, &account, "take-2"));
    }

    #[test]
    fn with_the_clean_up_off_a_clean_take_is_as_spoken() {
        use Level::*;
        assert_eq!(without_clean_if_off(Clean, false), AsSpoken);
        assert_eq!(without_clean_if_off(Clean, true), Clean);
        // The other levels are what they are.
        assert_eq!(without_clean_if_off(Rewrite, false), Rewrite);
        assert_eq!(without_clean_if_off(AsSpoken, false), AsSpoken);
    }

    #[test]
    fn the_model_setting_falls_back_when_missing_or_malformed() {
        let store = Store::open_in_memory().unwrap();
        let account = store.ensure_default_account().unwrap().id;
        assert_eq!(model_setting(&store, &account), DEFAULT_REWRITE_MODEL);
        store
            .set_setting(&account, "rewrite_model", "claude-sonnet-5-5")
            .unwrap();
        assert_eq!(model_setting(&store, &account), "claude-sonnet-5-5");
        store
            .set_setting(&account, "rewrite_model", "not a model/../x")
            .unwrap();
        assert_eq!(model_setting(&store, &account), DEFAULT_REWRITE_MODEL);
    }
}
