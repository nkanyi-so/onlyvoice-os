# SPEC — OnlyVoice

## What this is

A voice tool you can rely on completely. Hold a key, speak, and polished text appears where your cursor is — in Slack, Cursor, a browser, anywhere. Speak for twenty minutes and a review window catches the transcript instead, ready to polish, edit, and send wherever it's needed. Everything — recording, transcription, cleanup — happens on this Mac. No credit balance can run out mid-recording, no dropped connection can eat a memo, and no audio ever leaves the machine. It is built for one person: you.

## Who it's for and the single job

One user (the author), on an M3 MacBook Pro (16GB, macOS 14 today, macOS 26 eventually). The job: **turn spoken thought into finished text in the place it's needed, with zero fear of losing a word.** iPhone capture is phase 2; the core is designed so a phone client plugs in without rework.

## The pipeline (product view)

1. **Capture** — hold the hotkey (quick dictation) or toggle it (long memo). A minimal HUD pill shows live levels and elapsed time. Audio streams to disk in fsync'd chunks *as you speak* — a crash, force-quit, or power loss loses at most the last few seconds, never the recording.
2. **Transcribe** — on-device ASR (Parakeet TDT v3 and Whisper large-v3-turbo; the primary engine is chosen empirically by benchmarking both on the author's own voice — SA English accent). A long recording is transcribed after it stops, in one pass or in chunks, at roughly 12 times real time (a 20-minute memo takes under two minutes). Confidence signals gate the output for the recording as a whole: text from silence, decoder loops and suspected truncation are flagged and never inserted on their own. *Not built: transcription while still recording, and flags per segment.*
3. **Polish** — a local LLM (Qwen3-4B-instruct via Ollama, loopback-only) applies the versioned polish prompts (ported from the previous apps' eval-validated `v3-candidate`, with the prompt-injection guard), gated by deterministic scorers before it may replace raw text. **Polish can never block delivery**: if the model is unavailable or slow (10s delivery deadline), the transcript is delivered without polish (hesitation sounds and stutters removed, nothing else changed), the polish retries in the background after an error or a missed deadline, and any recording can be re-polished from the review window.

   Every take has three levels. **As spoken** is the transcript. **Clean** is the local polish above. **Rewrite** restructures and tightens the text with a hosted model (Anthropic Messages API; the model is a setting). Rewrite is asked for per take: hold ⇧ with the hotkey, or choose it in the window. It sends the transcript text of that one take and nothing else, with the author's own key from the Keychain. Its output goes through the same checker, with the formatting rule replaced by stripping stray markdown; a rejected rewrite is kept for viewing and the take stays at Clean. With no key, Rewrite is unavailable and Clean is used.
4. **Deliver** — adaptive by duration (default threshold 45s, configurable):
   - **Short** → insert at cursor in the frontmost app: paste (the clipboard is put back afterwards, every item and type that can be read, and the dictation is marked transient so clipboard managers skip it), with simulated keystrokes as the fallback. *Not built: Accessibility-API insertion.*
   - **Long** → review window: raw/polished panes, edit-in-place, then Insert / Copy. Each recording gets a short title from the local model.
5. **Remember** — everything lands in local SQLite + audio files: searchable history, re-transcribe/re-polish any past recording, author-controlled retention.

**The one cloud path (text only, explicit, the author's key):** the Rewrite level. Transcript text of one take goes to `api.anthropic.com`, never audio, only when asked for. Default is fully local.

## Core entities (data model)

- **Recording** — id, started_at, duration, status (`recording | recovering | transcribing | done | failed`), audio chunk paths, source device. Owns everything below. Audio on disk is canonical until the author's retention policy deletes it.
- **Chunk** — ordered audio segment (~10s, WAV) with fsync guarantee; unit of crash recovery and incremental transcription.
- **Transcript** — raw text + per-segment timings, engine + model version. One per recording (regenerable from audio).
- **Polish** — polished text, prompt_version, model, token/latency stats; editable (edits stored, usable as future eval ground truth). Regenerable from transcript.
- **Polish** rows also hold rewrites, told apart by a prompt version starting `rewrite-`.
- **ActionOutput** — *Not used: the table exists; the actions that wrote to it were removed in December 2026.*
- **DictionaryEntry** — personal vocabulary (names, jargon) applied as a Whisper recognition hint and in the polish prompt.
- **AppProfile** — per-app tone/format preset keyed on frontmost app bundle id. *Not built: the table exists and nothing reads or writes it.*
- **Account** — the local identity that owns all of the above (every row is scoped by `account_id`). Fields: UUIDv7 id, display name, created_at. One default account is created on first launch and there is no screen to create or switch accounts. **No auth server exists**, and there is no password, keypair or Keychain entry (removed 2026-12-02, DECISIONS #19).

SQLite in `~/Library/Application Support/com.onlyvoice.app/` (deliberately NOT `…/OnlyVoice` — the case-insensitive filesystem makes that the same directory as the retired Electron app's `onlyvoice` data dir); audio under `recordings/<id>/`; source of truth is always the local disk. Schema versioned with forward migrations from day 1 (phase-2 phone sync depends on it).

## In scope — v1

Each line carries one status as of 2 December 2026: **built and tested**, **built, untested**, or **not built**. `VERIFY.md` gives the test behind each "tested".

| Scope item | Status |
|---|---|
| Global hold-to-talk and toggle recording | built, untested |
| Menu-bar app and HUD pill | built, untested |
| Crash-safe chunked capture, and repair of a crashed session on disk | built and tested |
| Launch finding finished recordings the database lost track of | built and tested |
| The app transcribing a recovered session at launch | built, untested |
| Disk preflight | built and tested |
| Microphone-change handling | built and tested |
| Sleep handling | built, untested |
| On-device ASR with both engines, default chosen by benchmark | built and tested |
| Custom dictionary (biases Whisper only) | built, untested |
| Confidence gating for a whole recording (silence, loops, truncation) | built and tested |
| Confidence flags per segment in the review window | not built |
| Local LLM polish | built and tested |
| Fallback to the unpolished transcript when polish fails, is held back or misses its deadline | built, untested |
| Deterministic polish checker and versioned prompts | built and tested |
| Polish eval harness ported from the previous apps | not built |
| Adaptive insert-or-review routing | built and tested |
| Insertion by paste, then simulated typing | built, untested |
| Full clipboard restore after a paste, with the dictation marked transient | built and tested |
| Insertion through the Accessibility API | not built |
| Per-app tone presets | not built |
| Review window with editing | built, untested |
| Rewrite level: request, checker, set-aside, key handling | built and tested |
| Rewrite against the real API, and the ⇧ hotkey | built, untested |
| Review window filling in while a memo is still transcribing | not built |
| History search (the store query) | built and tested |
| History and search in the window | built, untested |
| Retention: finding recordings whose audio has expired | built and tested |
| Retention: deleting that audio at launch | built, untested |
| Learned vocabulary corrections | built and tested |
| Discard decisions and pause in the recorder | built and tested |
| Restart, and the discard, pause and undo wiring in the app | built, untested |
| One default local account with account-scoped data | built and tested |

## Out of scope — v1

- iPhone client (phase 2; schema/prompts/chunk format designed for it).
- Any server, server-backed auth, sync, telemetry, or auto-update phoning home (accounts exist but are purely local — see Account entity).
- Streaming words-appear-as-you-speak insertion (Aqua-style); batch-then-insert only.
- Windows/Linux, multilingual ASR, meeting-length (30min+) streaming sessions, screenshot/OCR context, distribution to other users, monetization.

## Stack

| Piece | Choice | Why |
|---|---|---|
| Shell | **Tauri 2** (Rust core + TypeScript/React UI) | Native-grade weight (~15MB idle) and real OS access, UI in the author's strongest language; Handy proves the exact pattern |
| Audio | `cpal` → `rubato` resampler → chunked WAV writer | Direct CoreAudio access, device-change events, no runtime deps |
| ASR | **`transcribe-rs`** (MIT, from Handy): whisper.cpp + Parakeet v3 ONNX | Battle-tested engine wrapper; both target models behind one trait |
| Polish LLM | Ollama running `qwen3:4b-instruct`, via localhost API | Easiest model management; app degrades gracefully if absent |
| Hotkeys | Tauri global-shortcut plugin (the discard and restart keys are registered only while recording) | Push-to-talk needs key-down/key-up, not just activation |
| Insertion | `NSPasteboard` and CoreGraphics key events through `objc2` and `core-graphics` (`crates/ov-mac`) | Paste first, simulated typing as the fallback |
| Storage | `rusqlite` (bundled SQLite) | Local, fast, no daemon |
| Evals | Deterministic polish checker, live Ollama tests, and the `ov-bench` tools (WER benchmark, engine comparison) | The verifier is the product's quality floor |

Later (macOS 26): Apple SpeechTranscriber as a third ASR engine and Foundation Models as an alternative polish backend — additive, never required.

## Security posture (summary)

Default-deny egress: the app makes no network calls except (a) explicit, checksummed model downloads (a command-line tool, not the app), (b) the Rewrite level: transcript text of one take to `api.anthropic.com`, only when asked for, (c) localhost Ollama. No telemetry of any kind. Inserted text is never logged. After a paste-insertion the whole clipboard is restored. Webview loads only bundled assets under strict CSP. Full detail in DECISIONS.md #9 and VERIFY.md.
