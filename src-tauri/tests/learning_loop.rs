//! End-to-end test of the vocabulary learning loop: a review-window edit is
//! mined into rules, stored, approved, and then applied to a fresh transcript.
//! Uses the real corrections observed in production.

use ov_store::{CorrectionStatus, MemoryKeyStore, Store};

fn store_with_account() -> (Store, String) {
    let store = Store::open_in_memory().unwrap();
    let id = store
        .create_account("Me", &MemoryKeyStore::default())
        .unwrap()
        .id;
    (store, id)
}

/// Mirrors `learn_from_edit` in the app: mine an edit into SUGGESTIONS only.
/// Nothing is applied and nothing reaches the dictionary without approval.
fn learn(store: &Store, account: &str, before: &str, after: &str) {
    for rule in ov_asr::mine_corrections(before, after) {
        store.upsert_correction(account, &rule.heard, &rule.meant).unwrap();
    }
}

/// Mirrors `ui_set_correction`: approving also adds the canonical term to the
/// dictionary, where it biases recognition without rewriting anything.
fn approve(store: &Store, account: &str, id: &str, meant: &str) {
    store.add_dictionary_entry(account, meant).unwrap();
    store
        .set_correction_status(account, id, CorrectionStatus::Approved)
        .unwrap();
}

fn approved_rules(store: &Store, account: &str) -> Vec<ov_asr::MinedRule> {
    store
        .list_corrections(account, Some(CorrectionStatus::Approved))
        .unwrap()
        .into_iter()
        .map(|c| ov_asr::MinedRule {
            heard: c.heard,
            meant: c.meant,
        })
        .collect()
}

#[test]
fn an_edit_teaches_the_app_a_word_it_then_fixes() {
    let (store, acc) = store_with_account();

    // The user fixes the app's most frequent mistake in the review window.
    learn(
        &store,
        &acc,
        "we should put mixed panel on the landing page",
        "we should put Mixpanel on the landing page",
    );

    // It arrives as a SUGGESTION — never applied without consent.
    let suggested = store
        .list_corrections(&acc, Some(CorrectionStatus::Suggested))
        .unwrap();
    assert_eq!(suggested.len(), 1);
    assert_eq!(suggested[0].heard, "mixed panel");
    assert_eq!(suggested[0].meant, "Mixpanel");
    // Unapproved ⇒ a new transcript is untouched.
    let fresh = "the mixed panel dashboard is live";
    assert_eq!(ov_asr::apply_corrections(fresh, &approved_rules(&store, &acc)).1, 0);

    // Nothing has touched the dictionary yet — mining alone must not bias
    // recognition, or ordinary editorial rewrites would poison it.
    assert!(store.dictionary(&acc).unwrap().is_empty());

    // The user approves it in Settings.
    approve(&store, &acc, &suggested[0].id, &suggested[0].meant);
    let (fixed, n) = ov_asr::apply_corrections(fresh, &approved_rules(&store, &acc));
    assert_eq!(fixed, "the Mixpanel dashboard is live");
    assert_eq!(n, 1);

    // The canonical term also became a dictionary hint (biases recognition).
    assert!(store.dictionary(&acc).unwrap().contains(&"Mixpanel".to_string()));
}

#[test]
fn repeat_corrections_accumulate_and_rank() {
    let (store, acc) = store_with_account();
    for _ in 0..3 {
        learn(&store, &acc, "open mixed panel now", "open Mixpanel now");
    }
    learn(&store, &acc, "check the track arrows", "check the tracker rows");
    let all = store.list_corrections(&acc, None).unwrap();
    // Most-corrected first — this is what Settings shows at the top.
    assert_eq!(all[0].meant, "Mixpanel");
    assert_eq!(all[0].hits, 3);
    assert_eq!(all[1].hits, 1);
}

#[test]
fn the_cody_rule_is_anchored_and_stays_safe_end_to_end() {
    let (store, acc) = store_with_account();
    // The user corrects a name that is ONLY wrong in one context.
    learn(
        &store,
        &acc,
        "i was listening to cody sanchez on the podcast",
        "I was listening to Codie Sanchez on the podcast",
    );
    let mined = store.list_corrections(&acc, None).unwrap();
    assert_eq!(mined.len(), 1);
    // Anchored to the surname — never a bare cody → Codie rule.
    assert_eq!(mined[0].heard, "cody sanchez");
    assert_eq!(mined[0].meant, "Codie Sanchez");
    approve(&store, &acc, &mined[0].id, &mined[0].meant);
    let rules = approved_rules(&store, &acc);

    // A different Cody is left completely alone.
    let (out, n) = ov_asr::apply_corrections("Cody from the design team shipped it", &rules);
    assert_eq!(out, "Cody from the design team shipped it");
    assert_eq!(n, 0);
    // The real one is corrected.
    let (out2, n2) = ov_asr::apply_corrections("cody sanchez posted about it", &rules);
    assert_eq!(out2, "Codie Sanchez posted about it");
    assert_eq!(n2, 1);
}

#[test]
fn corrections_never_leak_between_accounts() {
    let (store, a) = store_with_account();
    let b = store
        .create_account("Other", &MemoryKeyStore::default())
        .unwrap()
        .id;
    learn(&store, &a, "use mixed panel here", "use Mixpanel here");
    let mined = store.list_corrections(&a, None).unwrap();
    approve(&store, &a, &mined[0].id, &mined[0].meant);
    assert!(store.list_corrections(&b, None).unwrap().is_empty());
    assert!(store.dictionary(&b).unwrap().is_empty());
}
