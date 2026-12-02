//! VERIFY §5 accounts criterion: two accounts, recordings never leak across,
//! ownership enforced in SQL — plus cascade and retention behaviour.

use ov_store::{RecordingStatus, Store, StoreError};

fn store_with_two_accounts() -> (Store, String, String) {
    let store = Store::open_in_memory().unwrap();
    let a = store.create_account("Account A").unwrap();
    let b = store.create_account("Account B").unwrap();
    (store, a.id, b.id)
}

fn seed_recording(store: &Store, account: &str, id: &str) {
    store
        .insert_recording(id, account, &format!("/tmp/{id}"), 1_000, Some("mic"))
        .unwrap();
    store
        .finish_recording(account, id, 2_000, 12.5, false, RecordingStatus::Done)
        .unwrap();
}

#[test]
fn recordings_never_leak_across_accounts() {
    let (store, a, b) = store_with_two_accounts();
    seed_recording(&store, &a, "rec-a1");
    seed_recording(&store, &b, "rec-b1");

    // Listing is account-scoped.
    let list_a = store.list_recordings(&a, 100, None).unwrap();
    let list_b = store.list_recordings(&b, 100, None).unwrap();
    assert_eq!(
        list_a.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["rec-a1"]
    );
    assert_eq!(
        list_b.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["rec-b1"]
    );

    // Direct fetch across accounts fails.
    assert!(matches!(
        store.get_recording(&b, "rec-a1"),
        Err(StoreError::NotFound(_))
    ));
    // Mutation across accounts fails and changes nothing.
    assert!(store.set_recording_title(&b, "rec-a1", "stolen").is_err());
    assert_eq!(store.get_recording(&a, "rec-a1").unwrap().title, None);
    // Deletion across accounts fails.
    assert!(store.delete_recording(&b, "rec-a1").is_err());
    assert!(store.get_recording(&a, "rec-a1").is_ok());
}

#[test]
fn transcript_and_polish_ownership_is_enforced() {
    let (store, a, b) = store_with_two_accounts();
    seed_recording(&store, &a, "rec-a1");

    // B cannot attach a transcript to A's recording.
    assert!(matches!(
        store.insert_transcript(&b, "rec-a1", "parakeet", "text", None),
        Err(StoreError::NotFound(_))
    ));
    let t = store
        .insert_transcript(&a, "rec-a1", "parakeet", "hello world", None)
        .unwrap();
    // B cannot read A's transcripts, polish them, or act on them.
    assert!(store.transcripts_for(&b, "rec-a1").is_err());
    assert!(matches!(
        store.insert_polish(&b, &t.id, "v3", "qwen3-4b", "polished", None, None),
        Err(StoreError::AccessDenied(_))
    ));
    // A can.
    let p = store
        .insert_polish(&a, &t.id, "v3", "qwen3-4b", "polished", None, Some(750))
        .unwrap();
    // B cannot save an edit on A's polish.
    assert!(store.save_polish_edit(&b, &p.id, "hacked").is_err());
    store.save_polish_edit(&a, &p.id, "my edit").unwrap();
    // Transcript edits: same ownership rules, and they persist (VERIFY §4).
    assert!(store.save_transcript_edit(&b, &t.id, "hacked").is_err());
    store
        .save_transcript_edit(&a, &t.id, "hello world, edited")
        .unwrap();
    let ts = store.transcripts_for(&a, "rec-a1").unwrap();
    assert_eq!(ts[0].edited_text.as_deref(), Some("hello world, edited"));
    assert_eq!(ts[0].text, "hello world"); // original preserved
}

#[test]
fn dictionary_and_settings_are_scoped() {
    let (store, a, b) = store_with_two_accounts();
    store.add_dictionary_entry(&a, "Thandi").unwrap();
    store.add_dictionary_entry(&a, "Eskom").unwrap();
    store.add_dictionary_entry(&b, "Alembic").unwrap();
    assert_eq!(store.dictionary(&a).unwrap(), vec!["Eskom", "Thandi"]);
    assert_eq!(store.dictionary(&b).unwrap(), vec!["Alembic"]);

    store.set_setting(&a, "hotkey", "right-option").unwrap();
    assert_eq!(store.get_setting(&b, "hotkey").unwrap(), None);
}

#[test]
fn deleting_a_recording_cascades_to_derived_rows() {
    let (store, a, _b) = store_with_two_accounts();
    seed_recording(&store, &a, "rec-a1");
    let t = store
        .insert_transcript(&a, "rec-a1", "whisper", "text", None)
        .unwrap();
    store
        .insert_polish(&a, &t.id, "v3", "qwen3-4b", "p", None, None)
        .unwrap();
    store.delete_recording(&a, "rec-a1").unwrap();
    // Derived rows are gone (cascade) — airtight row counts, not inference.
    assert!(store.transcripts_for(&a, "rec-a1").is_err()); // recording gone
    for table in ["transcripts", "polishes"] {
        let n = store.count_rows_for_test(table).unwrap();
        assert_eq!(n, 0, "{table} should be empty after cascade");
    }
}

#[test]
fn search_matches_title_transcript_and_polish() {
    let (store, a, b) = store_with_two_accounts();
    seed_recording(&store, &a, "rec-a1");
    seed_recording(&store, &a, "rec-a2");
    seed_recording(&store, &b, "rec-b1");
    store
        .set_recording_title(&a, "rec-a1", "Standup — rate limiter")
        .unwrap();
    let t = store
        .insert_transcript(&a, "rec-a2", "parakeet", "ingest queue thoughts", None)
        .unwrap();
    store
        .insert_polish(
            &a,
            &t.id,
            "v3",
            "qwen3-4b",
            "Ingest queue proposal for Thandi",
            None,
            None,
        )
        .unwrap();
    // Same text in B's world should not surface in A's search.
    store
        .insert_transcript(&b, "rec-b1", "parakeet", "rate limiter blah", None)
        .unwrap();

    let hits = |q: &str| {
        store
            .list_recordings(&a, 50, Some(q))
            .unwrap()
            .iter()
            .map(|r| r.id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(hits("rate limiter"), vec!["rec-a1"]);
    assert_eq!(hits("ingest queue"), vec!["rec-a2"]);
    assert_eq!(hits("Thandi"), vec!["rec-a2"]);
    assert!(hits("nothing matches this").is_empty());
}

#[test]
fn search_treats_like_metacharacters_literally() {
    let (store, a, _b) = store_with_two_accounts();
    seed_recording(&store, &a, "rec-bs"); // contains a backslash
    seed_recording(&store, &a, "rec-pc"); // contains percent + underscore
    seed_recording(&store, &a, "rec-plain");
    store
        .insert_transcript(
            &a,
            "rec-bs",
            "parakeet",
            r"open dir\subdir on the server",
            None,
        )
        .unwrap();
    store
        .insert_transcript(
            &a,
            "rec-pc",
            "parakeet",
            "we hit 95% of the goal_metric",
            None,
        )
        .unwrap();
    store
        .insert_transcript(
            &a,
            "rec-plain",
            "parakeet",
            "ordinary text about dirs",
            None,
        )
        .unwrap();

    let hits = |q: &str| {
        store
            .list_recordings(&a, 50, Some(q))
            .unwrap()
            .iter()
            .map(|r| r.id.clone())
            .collect::<Vec<_>>()
    };
    // Backslash is found, and does not act as an escape that corrupts the match.
    assert_eq!(hits(r"dir\subdir"), vec!["rec-bs"]);
    // % and _ match literally, not as wildcards.
    assert_eq!(hits("95%"), vec!["rec-pc"]);
    assert_eq!(hits("goal_metric"), vec!["rec-pc"]);
    // A bare % must not match everything.
    assert_eq!(hits("100%"), Vec::<String>::new());
    // `goal.metric` would match `goal_metric` if `_` were a wildcard.
    assert!(hits("goalXmetric").is_empty());
}

#[test]
fn needing_transcription_finds_orphans_and_skips_transcribed() {
    let (store, a, b) = store_with_two_accounts();
    // Stuck mid-transcription (crash/quit) → needs work.
    store
        .insert_recording("rec-stuck", &a, "/tmp/s", 1_000, None)
        .unwrap();
    store
        .finish_recording(
            &a,
            "rec-stuck",
            2_000,
            5.0,
            true,
            RecordingStatus::Transcribing,
        )
        .unwrap();
    // Failed before any transcript (engine unavailable) → needs work.
    store
        .insert_recording("rec-failed", &a, "/tmp/f", 1_500, None)
        .unwrap();
    store
        .finish_recording(&a, "rec-failed", 2_500, 5.0, true, RecordingStatus::Failed)
        .unwrap();
    // Failed but a (partial) transcript exists → terminal, not retried.
    store
        .insert_recording("rec-partial", &a, "/tmp/p", 1_600, None)
        .unwrap();
    store
        .finish_recording(&a, "rec-partial", 2_600, 5.0, true, RecordingStatus::Failed)
        .unwrap();
    store
        .insert_transcript(&a, "rec-partial", "parakeet", "partial text", None)
        .unwrap();
    // Done → not touched. Other account → invisible.
    seed_recording(&store, &a, "rec-done");
    seed_recording(&store, &b, "rec-b");

    let ids: Vec<String> = store
        .recordings_needing_transcription(&a)
        .unwrap()
        .iter()
        .map(|r| r.id.clone())
        .collect();
    assert_eq!(ids, vec!["rec-stuck", "rec-failed"]);

    // A row still marked `recording` is reported separately, per account.
    store
        .insert_recording("rec-left", &a, "/tmp/l", 1_700, None)
        .unwrap();
    let left: Vec<String> = store
        .recordings_still_marked_recording(&a)
        .unwrap()
        .iter()
        .map(|r| r.id.clone())
        .collect();
    assert_eq!(left, vec!["rec-left"]);
    assert!(store
        .recordings_still_marked_recording(&b)
        .unwrap()
        .is_empty());
    assert!(store
        .recordings_needing_transcription(&b)
        .unwrap()
        .is_empty());
}

#[test]
fn retention_finds_only_expired_done_recordings() {
    let (store, a, _b) = store_with_two_accounts();
    // Old + done + transcribed → expires.
    seed_recording(&store, &a, "rec-old");
    store
        .insert_transcript(&a, "rec-old", "whisper", "the words are kept", None)
        .unwrap();
    // Old + done but no transcript stored → the audio is the only copy of
    // what was said, so it must NOT be offered for deletion.
    seed_recording(&store, &a, "rec-untranscribed");
    // Old but still transcribing → must NOT be offered for audio deletion.
    store
        .insert_recording("rec-busy", &a, "/tmp/rec-busy", 1_000, None)
        .unwrap();
    store
        .finish_recording(
            &a,
            "rec-busy",
            2_000,
            5.0,
            false,
            RecordingStatus::Transcribing,
        )
        .unwrap();

    let ninety_days_later = 2_000 + 91 * 24 * 60 * 60 * 1000;
    let expired = store
        .recordings_with_expired_audio(&a, ninety_days_later, 90)
        .unwrap();
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].0, "rec-old");

    // After marking deleted, it is not offered again.
    store.mark_audio_deleted(&a, "rec-old").unwrap();
    assert!(store
        .recordings_with_expired_audio(&a, ninety_days_later, 90)
        .unwrap()
        .is_empty());
}

/// The two reads the window's list is built from are account-scoped too,
/// and the head really is only the head.
#[test]
fn list_reads_are_scoped_and_the_head_is_only_the_opening() {
    let (store, a, b) = store_with_two_accounts();
    seed_recording(&store, &a, "rec-a1");
    seed_recording(&store, &b, "rec-b1");
    store
        .insert_recording("rec-a2", &a, "/tmp/rec-a2", 5_000, Some("mic"))
        .unwrap();
    store
        .insert_transcript(
            &a,
            "rec-a1",
            "engine-old",
            "first attempt at the words",
            None,
        )
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2));
    store
        .insert_transcript(
            &a,
            "rec-a1",
            "engine-new",
            "héllo there, this is the take",
            None,
        )
        .unwrap();

    // Newest first, and only this account's.
    let times = store.recording_times(&a).unwrap();
    assert_eq!(
        times,
        vec![("rec-a2".to_string(), 5_000), ("rec-a1".to_string(), 1_000)]
    );
    assert_eq!(store.recording_times(&b).unwrap().len(), 1);

    // The latest transcript's opening characters (characters, not bytes).
    assert_eq!(
        store.transcript_head(&a, "rec-a1", 5).unwrap(),
        Some(("héllo".to_string(), "engine-new".to_string()))
    );
    // No transcript yet, and another account's recording: nothing.
    assert_eq!(store.transcript_head(&a, "rec-a2", 120).unwrap(), None);
    assert_eq!(store.transcript_head(&b, "rec-a1", 120).unwrap(), None);
}
