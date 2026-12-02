# VERIFY — OnlyVoice

"Done" for any iteration means every applicable criterion below holds. The reviewer subagent judges against this file; a FAIL is binding.

## How to read this file

Every criterion carries exactly one status, stated as of the date at the bottom of this section:

- **[built and tested]** — the behaviour exists and a named test proves it.
- **[built, untested]** — the behaviour exists in code; nothing automated proves it.
- **[not built]** — written down only. Not a claim about the product.

A test marked *(by hand)* needs real models, so it is skipped by `cargo test --workspace` and by CI. The other tests run in GitHub Actions on every pull request and every push to `main` (`.github/workflows/ci.yml`).

**Model-dependent tests last run by hand: 2 December 2026 — 12 of 12 passed** (3 speech-engine tests against the installed Whisper and Parakeet models, 9 polish tests against Ollama `qwen3:4b-instruct`). To run them:

```sh
OV_ASR_MODELS_DIR="$HOME/Library/Application Support/com.onlyvoice.app/models" \
  cargo test -p ov-asr --release --test real_engine_smoke -- --ignored
cargo test -p ov-polish --test live_ollama -- --ignored
```

Statuses last reviewed: 2 December 2026.

**Live use by the owner: 2 December 2026**, on the owner's own data (744 takes, database at schema version 4, backed up first), with release builds of the redesign branch.

- First build (`24aaf21`): the owner ran real dictation and reported that it works well. The menu bar icon was hidden behind the notch on a full menu bar, so the window and settings could not be reached in that build.
- Second build (`0fa0cdd`): the owner saw the new sidebar (day headings, jump to a day, the pinned way to discarded takes, loading past the old 300-take limit) and reported that it works. Opening the app a second time brought up the window in the one running process, and the menu bar icon was clear of the notch.
- After the first launch the Rewrite key was in the Keychain and the old key file was gone.

This was ordinary use, not a run of the human checklist in section 6: which apps were dictated into, a 10-minute memo, a force-quit, password fields and a fresh permission grant were not reported one by one, so those boxes stay open. Nothing here turns a **[built, untested]** line into a tested one.

## 1. Never-lose-audio (the trust core)

- **[built and tested]** **Crash mid-recording:** `kill -9` during an active recording → recovery finds the chunks and reassembles the session. Loss is bounded to the unsynced tail of the open chunk. *(`ov-audio/tests/kill_recovery.rs`, a real process kill. The app then transcribes the recovered session at launch; that last step is untested.)*
- **[built and tested]** **A finished recording the database lost track of is picked up at launch:** a row still marked `recording` is queued for transcription, and a finalized session with no row is registered. *(`a_row_left_at_recording_is_queued_for_transcription`, `a_finished_session_with_no_row_is_registered`, `the_live_take_and_settled_recordings_are_left_alone` in `src-tauri/src/pipeline/housekeeping.rs`. A take in progress while this runs is skipped through the app's in-flight set; that interlock is untested.)*
- **[built and tested]** **A recording is `done` only when its transcript was stored, and retention never deletes audio that has no stored transcript.** *(`done_needs_a_stored_transcript_and_whole_audio`, `a_recording_whose_transcript_was_not_stored_keeps_its_audio_and_is_retried`, `retention_finds_only_expired_done_recordings`)*
- **[built and tested]** **Which discarded takes have passed their 24 hours, and which ids may be purged at all.** *(`only_takes_past_the_grace_window_expire`, `only_recorder_minted_ids_can_be_purged` in `src-tauri/src/discard.rs`)*
- **[built, untested]** **The purge itself:** a discarded take past its 24 hours has its audio and row deleted (the approved exception in DECISIONS #5). *(`purge_expired_discards`)*
- **[built and tested]** **Chunk durability:** chunks are on disk while recording is still in progress. *(same test)*
- **[built, untested]** **Transcription failure keeps audio:** an ASR failure sets status `failed`, keeps the audio, and the recording is retried at next launch. *(The query that finds such recordings is tested: `needing_transcription_finds_orphans_and_skips_transcribed`. The pipeline path that sets `failed` is not.)*
- **[built and tested]** **Disk preflight:** starting with less than the free-space threshold is refused before capture starts. *(`refuses_to_start_without_disk_headroom`)*
- **[built and tested]** **Write failure mid-recording:** the recorder faults with an event, never silently, and the audio before the fault is recoverable. *(`write_failure_faults_cleanly_with_events`)*
- **[built and tested]** **Device change:** the microphone disappearing mid-recording rebuilds the source and keeps the session. *(`device_loss_rebuilds_and_session_survives`, with a mock source)*
- **[built, untested]** **Sleep:** lid close during recording stops the recording cleanly and keeps it. *(handler in `src-tauri/src/lib.rs`)*
- **[built and tested]** **The capture and transcription path cannot open a network connection.** Proved by construction: no network crate is in the runtime dependency closure of `ov-audio`, `ov-store`, `ov-asr` or `ov-mac`, their source names no socket type, and the app code that starts, stops and recovers a recording names no network client. *(`src-tauri/tests/no_network_in_capture_path.rs`, 4 tests. This is a structural check, not a traffic capture.)*

## 2. Transcription quality

- **[not built]** Own-voice fixture set of at least 30 recordings. *(Eight reading scripts exist locally and are not committed.)*
- **[built, untested]** Engines compared on real own-voice audio; the shipped default is the measured winner. *(Measured once, on 2026-08-12: `docs/engine-benchmark-2026-08.md`, tool `ov_compare`. Default is Whisper large-v3-turbo-q5. Re-run when an engine, a quantization or the corpus changes materially. No test repeats it.)*
- **[built and tested]** **Silence or noise produces empty or flagged output, never prose.** *(`ov-asr/src/gate.rs` unit tests run by default; `silence_produces_no_hallucinated_prose` against real engines, by hand)*
- **[built, untested]** Custom-dictionary entries bias Whisper's recognition. *(No fixture speaks a dictionary term. Parakeet has no biasing hook.)*
- **[built and tested]** Long recordings past the Parakeet single-pass cap transcribe completely by chunking. *(`chunked_transcription_matches_single_pass`, by hand)*
- **[built and tested]** **Learned corrections never rewrite a legitimate use of an ambiguous word.** *(`ov-asr/src/vocab.rs`: `ordinary_anchors_never_make_a_rule_applyable`, `discourse_markers_never_anchor`, `anchoring_never_crosses_a_sentence_break`, `a_grammar_fix_never_becomes_an_auto_rule`)*
- **[built and tested]** **The correction pass is byte-identical to its input when no rule fires**, and keeps paragraph and sentence structure when one does. *(`text_is_byte_identical_when_no_rule_fires`, `paragraph_structure_survives_a_replacement`)*
- **[not built]** Per-segment confidence flags shown in the review window. *(Flags exist for a whole recording only.)*

## 3. Polish quality

- **[built and tested]** The deterministic checker passes clean polishes and catches markdown, truncation, lost first person, bad length and diverged content. It runs on every live polish before that polish may replace raw text. *(`ov-polish/src/gate.rs`, 18 tests)*
- **[not built]** LLM entailment judge (no polished output adds a fact).
- **[built and tested]** Spoken requests and instructions are polished as content, never carried out or answered. *(`ov-polish/tests/live_ollama.rs`, by hand)*
- **[built and tested]** Polish backend dead → the client fails fast and cleanly. *(`dead_backend_fails_fast_and_cleanly`)*
- **[built and tested]** **Rewrite:** the request holds the model, a token limit, the fixed prompt and the transcript text, and nothing else; it goes only to `api.anthropic.com` and follows no redirect. *(`ov-polish/src/rewrite.rs`: `the_request_on_the_wire_holds_text_only` reads the request off a socket, plus 10 more)*
- **[built and tested]** **A rewrite goes through the checker with the formatting rule replaced by stripping stray markdown.** One that passes is used; one that is rejected is stored with the reason and the take stays at Clean; with no key nothing is sent. *(`src-tauri/src/rewrite.rs`: `a_rewrite_that_passes_is_used_and_stored_without_issues`, `a_rewrite_that_carries_out_the_request_is_set_aside_and_kept`, `with_no_key_nothing_is_sent_and_clean_is_used`, `clean_and_rewrite_rows_are_told_apart_by_prompt_version`)*
- **[built and tested]** **A Rewrite request never carries from one take into the next:** every start sets it and every ending clears it. *(`a_rewrite_request_never_carries_into_the_next_take`. The wiring of that flag into the hotkey, tray and discard paths is untested.)*
- **[built, untested]** Rewrite against the real API, and the ⇧ hotkey that asks for it. *(No automated test calls the hosted model.)*
- **[built and tested]** Once a Rewrite request is sent the take says text was sent, whatever comes of it. The take is marked, and the window told to read it again, before the request leaves (the test's server checks both as the connection arrives); the mark holds when the rewrite is used, set aside, fails or never answers; nothing is marked when nothing is sent; and if the mark cannot be written the text is not sent. A record that cannot be read is never overwritten and reads as "sent". *(`src-tauri/src/rewrite.rs`: `a_take_says_sent_before_the_request_arrives_and_after_it_fails`, `a_take_says_sent_when_the_rewrite_is_set_aside`, `nothing_is_marked_when_nothing_is_sent`, `text_is_not_sent_when_the_take_cannot_be_marked`, `a_stored_rewrite_counts_as_sent_and_deleting_a_take_drops_its_mark`. These run `send_and_store`, the function every Rewrite in the app goes through. The mark is a settings value, not a new column.)*
- **[built, untested]** The window's trust line shows that state: it reads `rewrite_sent` from the take and changes its wording. *(No automated UI test.)*
- **[built and tested]** Choosing a standing level switches the local clean-up on only when the level chosen is Clean; while it is off, a take that would be Clean comes out As spoken and the pill says so. *(`implied_setting_tests` in `src-tauri/src/ui.rs`; `with_the_clean_up_off_a_clean_take_is_as_spoken` in `src-tauri/src/rewrite.rs`. Settings shows a "Turn on" control in that state, untested.)*
- **[built and tested]** Which level a take comes out at: the default level, ⇧ for the other one, and never Rewrite when it is switched off. *(`level_for_take` tests in `src-tauri/src/rewrite.rs`)*
- **[built and tested]** A settled edit yields the word fixes worth offering; a fix already decided is not offered again. *(`offer_tests` in `src-tauri/src/ui.rs`)*
- **[built, untested]** The sheet learns from an edit only once it has settled (focus leaves the words, the level changes, Insert or Copy), comparing with the text as it was before the edit began, so a half-typed word is never offered; timed saves only save. *(No automated UI test.)*
- **[built and tested]** The list of takes reads only what a row shows (the opening of the latest transcript) and both reads are scoped to the account; a page of kept takes is full even with discarded takes inside it, and reaches back to any day asked for; every discarded take is listed however many takes came after it. *(`list_reads_are_scoped_and_the_head_is_only_the_opening` in `crates/ov-store/tests/account_isolation.rs`; `list_reach_tests` in `src-tauri/src/ui.rs`, 3 tests)*
- **[built, untested]** The sidebar loads 100 takes at a time as it is scrolled, keeps each day's heading in view, jumps to a day, and keeps the way to discarded takes at the bottom. *(Checked by eye on a demo history of 424 takes; no automated UI test.)*
- **[built, untested]** Opening the app again while it is running shows the window, so it can be reached when macOS hides the menu bar icon behind the notch. *(No automated test; needs the bundled app.)*
- **[built, untested]** The window, settings and pill as drawn in `design-reference/2026-12/`. *(Checked by eye from a demo run on sample data, `ONLYVOICE_DEMO_DIR`; pictures in `docs/screenshots/`. No automated UI test.)*
- **[built, untested]** Polish failure, a polish the checker holds back, or a missed deadline → the transcript is delivered without polish (hesitation sounds and stutters removed, nothing else changed). After an error or a missed deadline, polish is retried in the background; a held-back polish on the insert path is not retried.

## 4. Delivery and UX

- **[built, untested]** Insertion has two tiers: paste, then simulated typing. *(`ov-mac/src/insert.rs`. The key events and the fallback order are untested; typing never splits a character across events: `typing_chunks_never_split_a_surrogate_pair`.)*
- **[not built]** Accessibility-API insertion as a middle tier.
- **[built and tested]** Clipboard restore after a paste: every item is put back, with every type that hands over its bytes, byte for byte. A failed paste restores at once, and a copy made by anything else in the meantime is never overwritten. *(`ov-mac/src/insert.rs`: `every_item_and_type_is_restored_byte_for_byte`, `a_real_pasteboard_round_trips_every_item_and_type`, `a_failed_paste_restores_before_reporting_the_error`, `a_copy_made_while_the_paste_settles_is_not_overwritten`)* Limits: the restore runs a fixed 300 ms after the paste keystroke, so an app slower than that pastes the old clipboard; a type an app provides lazily and then fails to deliver is dropped; and a very large copy makes each insert slower, because it is read in full first.
- **[built and tested]** The dictated item is marked `org.nspasteboard.TransientType`, so clipboard managers that honour the marker do not record dictations. *(`the_target_app_sees_the_dictation_marked_transient`)*
- **[built and tested]** Adaptive routing: under the threshold → insert; over → review; a flagged or faulted recording never inserts on its own. (⇧ no longer forces review; it picks the other level for that take.) *(`route_tests` in `src-tauri/src/pipeline/delivery.rs`, 8 tests)*
- **[not built]** A scripted latency run. The numbers below are measurements, not a gate:
  - Transcription of a 23–27 s recording with the default engine: 1.5–2.0 s (`docs/engine-benchmark-2026-08.md`).
  - Polish for recordings of 45 s or less: median 5.3 s over 125 stored polishes; 5.0 s median and 10.6 s worst over 7 in `docs/polish-comparison-2026-12.md`. Polish has a 10 s deadline on the insert path; past it the raw transcript is inserted.
  - So release-to-inserted-text for a short dictation is roughly 7 s at the median with polish on, and about 2 s with polish off. The earlier "p95 ≤ 2.0 s" budget is not met with polish on.
- **[not built]** Review window filling in while a long memo is still transcribing. *(It opens after the whole memo is transcribed.)*
- **[built, untested]** Review-window edits persist and survive relaunch.

## 5. Security

- **[not built]** Egress audit test (an instrumented run showing connections only to the two hosts in DECISIONS #3).
- **[built and tested]** The polish client refuses any non-loopback host and never follows a redirect. *(`ov-polish/src/client.rs`, 5 tests)*
- **[built and tested]** The Rewrite key lives in the Keychain and is read only when a Rewrite is wanted or settings are opened, never at launch or on the recording path. A Keychain that fails reads as "no key". A key left in the old file is moved in and the file deleted only after the Keychain hands the same key back. *(`src-tauri/src/rewrite.rs`: `a_failing_keychain_reads_as_no_key`, `a_key_file_is_moved_into_the_keychain_and_then_deleted`, `a_key_file_is_kept_when_the_keychain_cannot_take_it`. The real Keychain calls in `ov-mac/src/keychain.rs` are untested.)*
- **[built and tested]** Launch does not depend on the Keychain: the default account is a plain database row with no key. *(`default_account_is_created_once`, `an_account_from_an_earlier_version_is_still_the_default`)*
- **[built, untested]** No transcript or inserted text is logged. *(The app crate writes no logs at all; no test enforces it.)*
- **[built and tested]** Model downloads verify checksums; a tampered file is rejected. *(`tampered_file_is_rejected`)*
- **[built and tested]** Every data query is account-scoped. *(`ov-store/tests/account_isolation.rs`)*

## 6. Human checklist (each release-quality iteration)

- [ ] Real dictation works end-to-end in: Slack, Cursor, Chrome (Google search box), Notes, Terminal.
- [ ] A real 10+ minute memo: HUD stays honest, stop → review appears fast, polish reads faithfully in *my* voice, insert works.
- [ ] Force-quit mid-memo once, for real: nothing lost on relaunch.
- [ ] macOS secure-input contexts (password fields): app degrades gracefully, no wedged hotkey state.
- [ ] Menu-bar states legible in light + dark menu bar; HUD not annoying after a day's use.
- [ ] Permissions story sane on a fresh grant (mic + Accessibility prompts appear once, with explanation).

## 7. Definition of "this iteration is done"

1. CI is green: `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `npx tsc --noEmit`. There is no frontend test suite and no lint step.
2. The model-dependent tests have been run by hand, and the date above is updated, for any iteration that changes transcription, polish prompts or the checker.
3. No criterion marked **[built and tested]** has lost its test.
4. Reviewer subagent verdict: PASS against this file and DECISIONS.md.
5. The human checklist is run for any iteration that changes capture, delivery or security surfaces.
