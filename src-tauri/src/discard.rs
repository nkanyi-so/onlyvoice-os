//! Discarded takes: a recording the user threw away mid-capture (Esc) or
//! restarted (⌥⌫).
//!
//! A discard is deliberately SOFT. Esc is one stray keypress, and invariant
//! #1 of this app is that recorded audio is never lost — so a discarded take
//! keeps its audio on disk, is hidden from history, is never transcribed on
//! its own, and is purged only after a grace window. Until then it can be
//! recovered and transcribed like any other recording.
//!
//! Bookkeeping lives in the account's settings (one JSON map, recording id →
//! discard time) rather than in a new recording status: `recordings.status`
//! carries a CHECK constraint, so a new status would mean rebuilding the
//! table that is this app's source of truth. The recording row itself is
//! finished as `done` with no transcript, which launch reconciliation
//! already leaves alone.

use std::collections::BTreeMap;
use std::time::Duration;

use ov_store::Store;

const SETTING_KEY: &str = "discarded_recordings";

/// How long a discarded take stays recoverable.
pub const GRACE_MS: u64 = 24 * 60 * 60 * 1000;

/// A take at least this long needs the discard key pressed twice.
pub const CONFIRM_AFTER: Duration = Duration::from_secs(60);
/// The second press must land inside this window after the first…
pub const CONFIRM_WINDOW: Duration = Duration::from_secs(4);
/// …but not so soon that key auto-repeat could confirm on its own.
pub const CONFIRM_DEBOUNCE: Duration = Duration::from_millis(300);

/// What a press of the discard key should do.
#[derive(Debug, PartialEq, Eq)]
pub enum Press {
    /// Throw the take away now.
    Discard,
    /// Long take, first press: ask for a second one.
    AskAgain,
    /// Auto-repeat of the press that armed the confirmation: do nothing.
    Ignore,
}

/// Decide a discard press from how long the take has run and how long ago a
/// previous press armed the confirmation (if one did).
pub fn decide_press(recorded: Duration, armed_ago: Option<Duration>) -> Press {
    if recorded < CONFIRM_AFTER {
        return Press::Discard;
    }
    match armed_ago {
        Some(ago) if ago < CONFIRM_DEBOUNCE => Press::Ignore,
        Some(ago) if ago <= CONFIRM_WINDOW => Press::Discard,
        _ => Press::AskAgain,
    }
}

/// Recording id → when it was discarded (ms since epoch).
pub type Discards = BTreeMap<String, u64>;

pub fn load(store: &Store, account_id: &str) -> Discards {
    store
        .get_setting(account_id, SETTING_KEY)
        .ok()
        .flatten()
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

fn save(store: &Store, account_id: &str, discards: &Discards) -> ov_store::Result<()> {
    let json = serde_json::to_string(discards).unwrap_or_else(|_| "{}".into());
    store.set_setting(account_id, SETTING_KEY, &json)
}

pub fn mark(store: &Store, account_id: &str, recording_id: &str, now_ms: u64) -> ov_store::Result<()> {
    let mut discards = load(store, account_id);
    discards.insert(recording_id.to_string(), now_ms);
    save(store, account_id, &discards)
}

/// Returns whether the recording was marked.
pub fn unmark(store: &Store, account_id: &str, recording_id: &str) -> ov_store::Result<bool> {
    let mut discards = load(store, account_id);
    let was_marked = discards.remove(recording_id).is_some();
    if was_marked {
        save(store, account_id, &discards)?;
    }
    Ok(was_marked)
}

/// Recording ids are UUIDs minted by the recorder. The purge joins an id
/// onto the recordings directory and deletes it, so anything else — ".",
/// "..", a path — must never get that far.
pub fn is_recording_id(id: &str) -> bool {
    id.len() == 36
        && id.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// Ids whose grace window has passed.
pub fn expired(discards: &Discards, now_ms: u64) -> Vec<String> {
    discards
        .iter()
        .filter(|(_, &at)| now_ms.saturating_sub(at) >= GRACE_MS)
        .map(|(id, _)| id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ov_store::MemoryKeyStore;

    fn store_with_account() -> (Store, String) {
        let store = Store::open_in_memory().unwrap();
        let account = store.create_account("Me", &MemoryKeyStore::default()).unwrap();
        (store, account.id)
    }

    #[test]
    fn a_short_take_is_discarded_on_the_first_press() {
        assert_eq!(decide_press(Duration::from_secs(3), None), Press::Discard);
        assert_eq!(decide_press(Duration::from_secs(59), None), Press::Discard);
    }

    #[test]
    fn a_long_take_needs_a_second_deliberate_press() {
        let long = Duration::from_secs(600);
        assert_eq!(decide_press(long, None), Press::AskAgain);
        // Key auto-repeat must not confirm.
        assert_eq!(decide_press(long, Some(Duration::from_millis(40))), Press::Ignore);
        assert_eq!(decide_press(long, Some(Duration::from_secs(1))), Press::Discard);
        // A stale first press starts over.
        assert_eq!(decide_press(long, Some(Duration::from_secs(30))), Press::AskAgain);
    }

    #[test]
    fn marks_round_trip_and_are_scoped_to_the_account() {
        let (store, me) = store_with_account();
        let other = store.create_account("Other", &MemoryKeyStore::default()).unwrap().id;
        assert!(load(&store, &me).is_empty());
        mark(&store, &me, "rec-1", 1_000).unwrap();
        mark(&store, &me, "rec-2", 2_000).unwrap();
        assert_eq!(load(&store, &me).len(), 2);
        assert!(load(&store, &other).is_empty());
        assert!(unmark(&store, &me, "rec-1").unwrap());
        assert!(!unmark(&store, &me, "rec-1").unwrap());
        assert_eq!(load(&store, &me).keys().collect::<Vec<_>>(), vec!["rec-2"]);
    }

    #[test]
    fn only_takes_past_the_grace_window_expire() {
        let mut discards = Discards::new();
        discards.insert("old".into(), 0);
        discards.insert("fresh".into(), GRACE_MS);
        assert_eq!(expired(&discards, GRACE_MS + 1), vec!["old".to_string()]);
        assert!(expired(&discards, GRACE_MS - 1).is_empty());
    }

    #[test]
    fn only_recorder_minted_ids_can_be_purged() {
        assert!(is_recording_id("019a8c1e-7b3a-7c2d-9f41-0123456789ab"));
        for bad in [
            "",
            ".",
            "..",
            "../other",
            "a/b",
            "019a8c1e-7b3a-7c2d-9f41-0123456789a",
            "019a8c1e/7b3a-7c2d-9f41-0123456789ab",
            "019a8c1e-7b3a-7c2d-9f41-0123456789ab/..",
        ] {
            assert!(!is_recording_id(bad), "{bad:?} accepted");
        }
    }

    #[test]
    fn a_corrupt_setting_reads_as_no_discards() {
        let (store, me) = store_with_account();
        store.set_setting(&me, SETTING_KEY, "not json").unwrap();
        assert!(load(&store, &me).is_empty());
    }
}
