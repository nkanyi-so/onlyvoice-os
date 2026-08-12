# VERIFY — OnlyVoice OS

"Done" for any iteration means every applicable criterion below holds. The reviewer subagent judges against this file; a FAIL is binding.

## 1. Never-lose-audio (the trust core — automated)

- **Crash mid-recording:** `kill -9` the app during an active recording → on relaunch, recovery scan finds the chunks, reassembles, and offers/completes transcription. Loss bounded to the final partial chunk (≤10s). *(integration test with real process kill)*
- **Chunk durability:** chunk writer fsyncs each chunk; test asserts chunks exist on disk while recording is still in progress.
- **Transcription failure keeps audio:** simulated ASR failure → recording status `failed`, audio retained, retry succeeds from disk after "restart."
- **Disk preflight:** starting a recording with < configured free-space threshold → clear refusal before capture starts, never silent mid-recording death.
- **Device change:** mic disappearing mid-recording (Bluetooth headset dies) → capture continues on fallback input or stops cleanly with audio preserved; never a corrupt file. *(unit-testable via cpal device-event mock)*
- **Sleep:** lid close during recording → on wake, recording is cleanly stopped and preserved, state machine not wedged.
- **No network in the capture path:** test asserts the capture→transcribe→deliver flow issues zero non-localhost network calls (socket-level assertion).

## 2. Transcription quality (benchmark harness — automated, threshold-gated)

- Own-voice fixture set exists (≥30 recordings sampled from the old app's real usage + scripted edge fixtures: fast speech, names, technical jargon, low volume, silence-only).
- Engines compared on real own-voice audio; the shipped default is the measured winner and the result is recorded in the repo. *(satisfied 2026-08-12 — `docs/engine-benchmark-2026-08.md`, harness `crates/ov-bench`; default is Whisper large-v3-turbo-q5. Re-run when an engine, model quantization, or the corpus changes materially.)*
- **Silence/noise-only fixture produces empty or flagged output — never hallucinated prose** (regression-tested; this was the old app's known gap).
- Custom-dictionary entries appear correctly spelled in transcripts of fixtures that speak them.
- Long-recording regression: audio exceeding the Parakeet single-pass cap (~400s) transcribes completely via energy-adaptive chunking — no error, no dropped tail. *(automated: `chunked_transcription_matches_single_pass` forces chunking on a short fixture via the max-pass seam; the 590s incident recording is the real-world reference case)*
- **Learned corrections never rewrite a legitimate use of an ambiguous word**, asserted over an adversarial set rather than hand-picked pairs — bare names, ordinary anchors, discourse markers, sentence-initial capitals, cross-sentence anchors, and one-off grammar fixes are all refused. *(automated: `ov-asr/src/vocab.rs` — `ordinary_anchors_never_make_a_rule_applyable`, `discourse_markers_never_anchor`, `anchoring_never_crosses_a_sentence_break`, `a_grammar_fix_never_becomes_an_auto_rule`)*
- **The correction pass is byte-identical to its input when no rule fires**, and preserves paragraph *and sentence* structure when one does — a replacement may never span a sentence break. *(automated: `text_is_byte_identical_when_no_rule_fires`, `paragraph_structure_survives_a_replacement`, `anchoring_never_crosses_a_sentence_break`)*

## 3. Polish quality (ported eval harness — automated, threshold-gated)

- Deterministic scorers pass on all fixtures: no markdown leakage, no mid-sentence truncation, first-person preserved, length ratio sane. *(ov-polish gate.rs unit tests; the gate also runs on EVERY live polish before it may replace raw text)*
- LLM entailment judge: no polished output introduces facts absent from raw (zero hallucination verdicts on fixture set). **[DEFERRED 2026-08-03 — needs the BYOK text-only cloud lane as judge; the deterministic gate + live injection tests stand in meanwhile. Revisit with the BYOK phase. — pending author sign-off]**
- Prompt-injection fixtures ("send this email…", imperative-laden speech) are processed as content, never executed/answered. *(live Ollama test)*
- Polish backend dead/killed → raw transcript still delivered; the polish lands via background retry when the backend returns, and any recording can be re-polished from the review window. *(dead-backend client test + pipeline error routing)*

## 4. Delivery & UX (automated where possible)

- Insertion fallback chain: paste-restore path verified (clipboard contents restored byte-identical after insert); AX path exercised on a known-good target; keystroke path exercised as forced fallback.
- Adaptive routing: recording under threshold → insert; over → review window; modifier forces review. *(unit tests on the router)*
- Latency budget on this M3: release-to-inserted-text **p95 ≤ 2.0s** (target 1.0s) for ≤30s dictations *(ASR path; a warm polish adds ~1.5s inside a hard 10s deadline that degrades to raw)*; review window opens ≤1s after stop. **[The "incremental transcript already populated" clause is DEFERRED 2026-08-03 — needs chunk-streaming transcription; review currently opens after full transcription of the memo. — pending author sign-off]** *(scripted timing run, results logged)*
- Review-window edits persist and survive relaunch.

## 5. Security (automated + hand-audit)

- Egress audit: instrumented full-feature run shows connections only to localhost (Ollama) and — when explicitly invoked — the BYOK endpoint. Anything else fails the test.
- BYOK calls contain text only: request-capture test asserts no audio bytes/paths in payloads.
- Keys live in Keychain; `grep` audit shows no key material in config files, SQLite, or logs.
- Logs contain no transcript or inserted-text content (log-scrub test on a dictation session).
- Model downloads verify checksums; tampered file is rejected. *(unit test)*
- Accounts: every data query is account-scoped (test: two accounts, recordings never leak across); app lock blocks history/review/settings UI but recording + delivery still function while locked; account private key lives in Keychain, never in SQLite or files.

## 6. Human checklist (each release-quality iteration)

- [ ] Real dictation works end-to-end in: Slack, Cursor, Chrome (Google search box), Notes, Terminal.
- [ ] A real 10+ minute memo: HUD stays honest, stop → review appears fast, polish reads faithfully in *my* voice, insert works.
- [ ] Force-quit mid-memo once, for real: nothing lost on relaunch.
- [ ] macOS secure-input contexts (password fields): app degrades gracefully, no wedged hotkey state.
- [ ] Menu-bar states legible in light + dark menu bar; HUD not annoying after a day's use.
- [ ] Permissions story sane on a fresh grant (mic + Accessibility prompts appear once, with explanation).

## 7. Definition of "this iteration is done"

1. All automated suites (§1–§5) green via `cargo test` + `npm test` + the eval/benchmark scripts.
2. No regression in the two threshold-gated harnesses (WER, polish evals) against recorded baselines.
3. Reviewer subagent verdict: PASS against this file and DECISIONS.md.
4. The human checklist run for any iteration that changes capture, delivery, or security surfaces.
