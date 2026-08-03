# SPEC — OnlyVoice OS

## What this is

A voice tool you can rely on completely. Hold a key, speak, and polished text appears where your cursor is — in Slack, Cursor, a browser, anywhere. Speak for twenty minutes and a review window catches the transcript instead, ready to polish, edit, and send wherever it's needed. Everything — recording, transcription, cleanup — happens on this Mac. No credit balance can run out mid-recording, no dropped connection can eat a memo, and no audio ever leaves the machine. It is built for one person: you.

## Who it's for and the single job

One user (the author), on an M3 MacBook Pro (16GB, macOS 14 today, macOS 26 eventually). The job: **turn spoken thought into finished text in the place it's needed, with zero fear of losing a word.** iPhone capture is phase 2; the core is designed so a phone client plugs in without rework.

## The pipeline (product view)

1. **Capture** — hold the hotkey (quick dictation) or toggle it (long memo). A minimal HUD pill shows live levels and elapsed time. Audio streams to disk in fsync'd chunks *as you speak* — a crash, force-quit, or power loss loses at most the last few seconds, never the recording.
2. **Transcribe** — on-device ASR (Parakeet TDT v3 and Whisper large-v3-turbo; the primary engine is chosen empirically by benchmarking both on the author's own voice — SA English accent). Long recordings transcribe incrementally per chunk, so stopping a 20-minute memo doesn't mean waiting 20 minutes. Confidence signals gate the output: low-confidence segments are flagged, never silently "fixed."
3. **Polish** — a local LLM (Qwen3-4B-instruct via Ollama, loopback-only) applies the versioned polish prompts (ported from the previous apps' eval-validated `v3-candidate`, with the prompt-injection guard), gated by deterministic scorers before it may replace raw text. **Polish can never block delivery**: if the model is unavailable or slow (10s delivery deadline), the raw transcript is delivered, the polish retries in the background, and any recording can be re-polished from the review window.
4. **Deliver** — adaptive by duration (default threshold 45s, configurable):
   - **Short** → insert at cursor in the frontmost app: clipboard-paste-with-restore primary, Accessibility-API direct insert where supported, simulated keystrokes as last resort.
   - **Long** → review window: incremental transcript, raw/polished panes, edit-in-place, then Insert / Copy / Actions (summary, key points, action items, title, email draft).
5. **Remember** — everything lands in local SQLite + audio files: searchable history, re-transcribe/re-polish any past recording, author-controlled retention.

**Optional cloud (text only, explicit, BYOK):** heavy actions on long memos (email drafts, summaries) may call the author's own Claude/OpenAI key from the Keychain — sending transcript text only, never audio, only on explicit invocation. Default is fully local.

## Core entities (data model)

- **Recording** — id, started_at, duration, status (`recording | recovering | transcribing | done | failed`), audio chunk paths, source device. Owns everything below. Audio on disk is canonical until the author's retention policy deletes it.
- **Chunk** — ordered audio segment (~10s, WAV) with fsync guarantee; unit of crash recovery and incremental transcription.
- **Transcript** — raw text + per-segment confidence, engine + model version. One per recording (regenerable from audio).
- **Polish** — polished text, prompt_version, model, token/latency stats; editable (edits stored, usable as future eval ground truth). Regenerable from transcript.
- **ActionOutput** — summary/email/etc., action type + prompt_version + model (local or BYOK-cloud).
- **DictionaryEntry** — personal vocabulary (names, jargon) applied via ASR biasing + post-substitution + polish prompt.
- **AppProfile** — per-app tone/format preset keyed on frontmost app bundle id (detected locally).
- **Account** — local identity that owns all of the above (every row is scoped by `account_id`). Fields: UUIDv7 id, display name, created_at, optional unlock credential (Touch ID via LocalAuthentication, or argon2id password hash), and an Ed25519 keypair (public key in DB, private key in macOS Keychain) — the stable identity a phase-2 phone client pairs against. A default account is created on first launch; the login/switch screen appears only when a second account exists or app lock is enabled. **No auth server exists**: accounts are rows in the local database. App lock gates the UI surfaces (history, review, settings); push-to-talk capture still works while locked — it's your machine, and audio safety outranks the lock.

SQLite in `~/Library/Application Support/com.onlyvoice.app/` (deliberately NOT `…/OnlyVoice` — the case-insensitive filesystem makes that the same directory as the retired Electron app's `onlyvoice` data dir); audio under `recordings/<id>/`; source of truth is always the local disk. Schema versioned with forward migrations from day 1 (phase-2 phone sync depends on it).

## In scope — v1

- Global hold-to-talk + toggle recording, menu-bar app, HUD pill.
- Crash-safe chunked capture; recovery scan on launch; never-lose-audio guarantees (disk preflight, mic-device-change handling, sleep handling).
- On-device ASR (both engines installed; benchmark harness picks the default), custom dictionary, confidence gating.
- Local LLM polish with graceful degradation; ported + improved prompt set; ported eval harness.
- Adaptive insert-vs-review; three-tier insertion fallback; per-app tone presets.
- Review window with incremental transcript, editing, actions.
- Searchable history with retention settings.
- Optional BYOK cloud text actions (Keychain-stored keys, per-call visibility).
- Local accounts: default account auto-created, account-scoped data, optional Touch ID/password app lock, sync-ready Ed25519 identity.

## Out of scope — v1

- iPhone client (phase 2; schema/prompts/chunk format designed for it).
- Any server, server-backed auth, sync, telemetry, or auto-update phoning home (accounts exist but are purely local — see Account entity).
- Streaming words-appear-as-you-speak insertion (Aqua-style); batch-then-insert only.
- Windows/Linux, multilingual ASR, meeting-length (30min+) streaming sessions, screenshot/OCR context, distribution to other users, monetization.

## Stack

| Piece | Choice | Why |
|---|---|---|
| Shell | **Tauri 2** (Rust core + TypeScript/React UI) | Native-grade weight (~15MB idle) and real OS access, UI in the author's strongest language; Handy proves the exact pattern |
| Audio | `cpal` + ring buffer → chunked WAV writer | Direct CoreAudio access, device-change events, no runtime deps |
| VAD | Silero VAD (ONNX) | Trim silence, segment long memos at natural pauses |
| ASR | **`transcribe-rs`** (MIT, from Handy): whisper.cpp + Parakeet v3 ONNX | Battle-tested engine wrapper; both target models behind one trait |
| Polish LLM | Ollama (MLX-backed) running Qwen3-4B-class, via localhost API | Easiest model management; app degrades gracefully if absent |
| Hotkeys | `rdev`/Tauri global-shortcut plugin | Push-to-talk needs key-down/key-up, not just activation |
| Insertion | `enigo` (paste + keystrokes) + `objc2` AX calls | The VoiceInk-proven three-tier chain |
| Storage | `rusqlite` (bundled SQLite) | Local, fast, no daemon |
| Secrets | macOS Keychain (`security-framework`) | BYOK keys never in files |
| Evals | Ported `eval-polish` harness + new WER benchmark (own-voice fixtures) | The verifier is the product's quality floor |

Later (macOS 26): Apple SpeechTranscriber as a third ASR engine and Foundation Models as an alternative polish backend — additive, never required.

## Security posture (summary)

Default-deny egress: the app makes no network calls except (a) explicit, checksummed model downloads, (b) explicit BYOK text-action calls, (c) localhost Ollama. No telemetry of any kind. Inserted text is never logged. Clipboard is restored after paste-insertion. Webview loads only bundled assets under strict CSP. Full detail in DECISIONS.md #9 and VERIFY.md.
