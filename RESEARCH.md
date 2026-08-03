# OnlyVoice OS — Landscape Research (July 2026)

Research phase for a personal, Wispr-Flow-class dictation tool: laptop-first (macOS), iPhone secondary.
Compiled 2026-07-31 from five parallel investigations: the `onlyvoice` and `onlyvoice-web` repos, Wispr Flow + competitors, cloud STT providers (retention policies verified against current official docs), and local/on-device models.

---

## 1. Executive summary

1. **Wispr Flow is a cloud product wearing a privacy costume.** All audio goes to their US cloud (Whisper-family ASR + Llama-family rewrite LLM, reportedly served via Baseten/OpenAI/Anthropic/Cerebras). Context Awareness — on by default — sends the active app name, surrounding textbox content, on-screen text, **and a screenshot of your active window** with each dictation. It had a major trust incident in late 2025 (researcher discovered screenshot uploads, got banned, CTO apologized) and its earlier SOC 2 came from the discredited Delve mill. $15/mo, no offline mode, ~800MB idle Electron client.
2. **The "AI formatting" that makes Wispr feel magical is exactly what you already built.** Flow is best understood as *a rewriter, not a transcriber*: ASR → LLM cleanup pass (filler removal, self-corrections, tone per app). Your `onlyvoice` polish prompts + the `scripts/eval-polish/` harness are the same core idea, and they're provider-agnostic.
3. **The big shift since you built your projects: on-device ASR caught up.** Apple's new SpeechAnalyzer/SpeechTranscriber API (macOS 26/iOS 26) benchmarks at ~2.1% WER on clean English — better than Whisper large — streaming, free, zero model download. NVIDIA Parakeet TDT v3 runs ~110x real-time in ~66MB RAM on the Apple Neural Engine. Local small LLMs (Qwen3-4B class via MLX/Ollama) do the cleanup pass in ~0.5–1.5s. A fully-local pipeline with zero marginal cost and zero data exfiltration is now the *default* architecture for quality Mac dictation tools — it's what VoiceInk and Handy (both open source) converged on.
4. **Your "OpenAI retains audio ~30 days" memory: still correct as the general API default, with a twist.** API data isn't used for training by default; abuse-monitoring logs are kept up to 30 days — but the audio transcription endpoints specifically are now listed with abuse-monitoring retention "None" and are ZDR-eligible. Meanwhile the provider you actually chose for privacy in `life-os` — **Deepgram — is now one of the *worst* defaults**: it persists audio and trains on it by default (MIP), and opting out (`mip_opt_out=true`, which life-os does set) roughly doubles the price.
5. **Your privacy rationale was never written down in onlyvoice-web.** That repo is 100% OpenAI with no provider comparison anywhere. The written artifact of the privacy decision lives in `life-os` (`packages/core/src/engine/transcribe.ts`): Deepgram Nova-3 + `mip_opt_out=true` with a "belt-and-braces" comment. Worth knowing: that comment's claim ("Deepgram's default is already zero-retention") is **no longer accurate** — with MIP on by default, it's the opposite.

---

## 2. How Wispr Flow actually works

- **Pipeline:** hotkey (default `fn`) → local capture → compressed audio over TLS to Wispr's cloud → ASR (Whisper-family) → LLM rewrite (Llama-family; text processing reportedly also via OpenAI/Anthropic/Cerebras) → text returned → inserted into the focused field. Batch, not streaming: nothing appears until you release the key (~700ms–2s typical, users complain at 1–2s).
- **The rewrite pass** does: filler removal, punctuation, self-correction handling ("actually, make that Tuesday"), custom dictionary substitution, per-app tone (Slack casual, email formal, IDE technical), and "Command Mode" voice edits of existing text.
- **Context Awareness (default ON)** sends per dictation: active app name, textbox content before/after cursor + selection, on-screen text, variable/file names in coding apps, conversation history, and a **screenshot of the active window**. Password fields excluded.
- **Insertion, macOS:** the single Accessibility permission gates hotkey, app detection, and insertion. Evidence (non-QWERTY failure modes) suggests simulated-keystroke fallback alongside AX insertion.
- **iOS:** custom keyboard extension + "Flow Sessions." iOS forbids mic access inside keyboard extensions entirely, so tapping the mic bounces briefly through the main app to open an audio session (5min/15min/1hr/∞ windows), audio is captured and sent to cloud from the main-app process, text comes back to the keyboard. Requires "Allow Full Access." Also Action Button/Shortcuts paths.
- **Privacy posture:** runs entirely in the cloud, not E2E-encrypted; with Privacy Mode OFF (historic default) dictations could be used for training. Post-backlash: training opt-in for new consumer accounts, Privacy Mode = no training + (with sync off) claimed zero server-side retention. SOC 2 Type I via A-LIGN (Apr 2026) after the Delve fiasco. US-hosted, no BYOK.
- **Business:** ~$56M raised through Series A; 2026 reports of ~$260M Series B at ~$2B valuation. Free tier 2,000 words/week; Pro $15/mo ($144/yr).

Key sources: Wispr security FAQ (docs.wisprflow.ai/articles/3467817258), Context Awareness doc (…/4678293671), Privacy Mode doc (…/4709791908), iPhone keyboard doc (…/7453988911), 9to5Mac 2025-06-30 (models), github.com/vkorost/wispr-flow-field-guide, modelpiper.com/blog/wispr-flow-privacy-incident.

## 3. Competitor landscape (macOS dictation, mid-2026)

| Tool | Local/Cloud | Engine | Price | Differentiator |
|---|---|---|---|---|
| **Superwhisper** | Local-first + optional cloud | Whisper tiny→large-v3-turbo, Parakeet; cloud LLM post-process | $8.49/mo · **$249.99 lifetime** | Power-user "modes" (hotkey+model+prompt+auto-activation per app) |
| **VoiceInk** | Local-first, BYOK cloud optional | whisper.cpp + Parakeet via FluidAudio | **$25–49 one-time; GPL-3.0, free from source** | The leading OSS Wispr alternative (~5.7k★); Power Mode per-app configs; screenshot+OCR context |
| **MacWhisper** | Local | Whisper, Parakeet | €59 one-time | File/meeting transcription first, dictation secondary |
| **Aqua Voice** | Cloud | proprietary "Avalon" | $8/mo | Streaming — words appear as you speak, <50ms start, ~1s insert |
| **Willow Voice** | Cloud | undisclosed | $12/mo | "Style memory" |
| **Handy** | **Fully offline** | whisper.cpp or Parakeet v3 ONNX (`transcribe-rs`), Silero VAD | **Free, MIT (~20k★)** | Rust/Tauri, cross-platform, privacy-absolute, no LLM pass |
| **Apple Dictation** | On-device (AS Macs) | Apple ASR | Free | Baseline everyone dunks on: ~88–90% acc, 30s timeout |

**Implementation patterns from the OSS apps (the hard-won knowledge):**
- **Push-to-talk:** global event tap (Accessibility permission). Handy uses Rust `rdev`; VoiceInk uses the `KeyboardShortcuts` Swift lib. Hold-to-talk + toggle modes both expected.
- **Text insertion — the three methods, in fallback order (VoiceInk):** ① Accessibility API direct insert (cleanest, layout-independent, but fails in many Electron apps/browsers) → ② simulated Cmd+V paste with **clipboard save-and-restore** (the workhorse for long text; Handy's default) → ③ CGEvent simulated keystrokes (universal, slow, breaks on non-QWERTY).
- **Streaming vs batch:** nearly everyone is batch because the LLM cleanup needs the full utterance. Aqua is the streaming exception and owns "fastest feel."
- **Context awareness:** frontmost app via NSWorkspace for tone presets; richer = selected text/clipboard/AX-tree text (Superwhisper) or screenshot+OCR (VoiceInk) — done locally, unlike Wispr's cloud upload.
- **What users hate, ranked:** privacy/trust of cloud tools; subscription fatigue; AI rewrite changing meaning; accuracy regressions; 1–2s latency; Electron bloat.

## 4. Cloud STT providers — quality, price, and (verified) retention

| Provider / best model | Streaming | $/audio-hr | Default retention | Trains on you by default? | ZDR |
|---|---|---|---|---|---|
| OpenAI gpt-4o-transcribe / -mini | Yes (Realtime) | $0.36 / $0.18 | 30-day abuse logs; transcription endpoints listed "None" | No | Eligible, approval-gated |
| Deepgram Nova-3 / Flux | Yes (best-in-class latency) | ~$0.26–0.46 (MIP price) | **Audio persisted (MIP)** | **Yes** | `mip_opt_out=true` at ~2× price |
| AssemblyAI Universal-3.5 | Yes | $0.15–0.45 | audio ≤48h, transcripts ~72h | **Yes unless opted out** | Streaming ZDR after training opt-out |
| **Groq Whisper large-v3 / turbo** | No (batch) | **$0.111 / $0.04** | **None** (≤30d trouble logs) | No | **Self-serve, all customers** |
| ElevenLabs Scribe v2 | Yes (~150ms) | $0.22–0.39 | Retained by default | "service improvement" | Enterprise-only |
| **Mistral Voxtral Transcribe 2 / Realtime** | Yes | **$0.18 / $0.36** | ~30-day abuse window (paid) | No (paid; free tier can) | Plan-gated — **but open weights: self-host** |
| Google Chirp 3 (STT v2) | Yes | ~$0.96 | **No logging by default** | No (opt-in program only) | Effectively default |
| Azure AI Speech | Yes | ~$1 | **None — in-memory only (real-time)** | No | Default behavior |
| Amazon Transcribe | Yes | $0.36–0.60 | **Stored, duration unpublished** | **Yes unless AWS-Org opt-out** | Clumsy |

**Privacy ranking (best → worst):** self-hosted open weights → Azure real-time → Google STT → Groq → Mistral paid → OpenAI → AssemblyAI (after opt-out) → ElevenLabs → Deepgram (default) → Amazon.

**Practical picks for a personal tool if cloud is ever needed:** Groq whisper-large-v3-turbo with self-serve ZDR ($0.04/hr — an hour of dictation a day costs ~$1.20/mo) or Mistral Voxtral Realtime ($0.36/hr, streaming, Apache-2.0 open weights as the escape hatch).

Retention sources: developers.openai.com/api/docs/guides/your-data · developers.deepgram.com/docs/the-deepgram-model-improvement-partnership-program · support.assemblyai.com articles/2240096256 · console.groq.com/docs/your-data · elevenlabs.io/docs/eleven-api/resources/zero-retention-mode · docs.mistral.ai/admin/monitor-comply/privacy-data-controls · docs.cloud.google.com/speech-to-text/docs/data-logging · learn.microsoft.com …/speech-to-text/data-privacy-security · docs.aws.amazon.com/transcribe/latest/dg/opt-out.html

## 5. Local / on-device — the state of the art

**English ASR quality is converged:** top open models sit within <1 WER point of each other (~5–6.3% avg on the Open ASR leaderboard); pick by speed, footprint, streaming, license.

| Model | WER (avg EN) | Why it matters |
|---|---|---|
| **Parakeet TDT 0.6B v3** (CC-BY-4.0) | 6.32% | The Mac-app default. RTFx ~3,300; via CoreML/ANE: ~110× real-time, **~66MB RAM** (FluidAudio). v2 slightly better for pure English. Weaker than Whisper on heavy accents/noise. |
| **Whisper large-v3-turbo** (MIT) | ~7.4% class | Robustness + 99-language fallback; ~1.6GB; ~5× real-time via whisper.cpp/Metal; best long-form. |
| **Apple SpeechTranscriber** (macOS 26/iOS 26) | **2.12% LibriSpeech clean** | Streaming, ~100ms finalization, auto-punctuation, OS-managed model, free. Limits: ~10 langs at launch, **no custom-vocabulary API**, needs macOS 26+. |
| Voxtral Mini 4B Realtime (Apache 2.0) | 7.68% | The fully-open *streaming* option. |
| Kyutai STT 1B/2.6B (CC-BY-4.0) | ~6.4% | True streaming, MLX-native; 1B runs on iPhone 16 Pro. |
| Moonshine v2 (MIT for EN) | Whisper-large-class at 245M | Streaming edge ASR, runs on phones. |

**Runtimes:** whisper.cpp (workhorse), **FluidAudio** (Parakeet CoreML/ANE — what VoiceInk uses), WhisperKit/Argmax SDK (CoreML, sub-100ms streaming on iPhone), sherpa-onnx (streaming zoo), MLX ecosystem (prototyping; Ollama now MLX-backed on Mac). Handy extracted its engine as `transcribe-rs` (Rust: Whisper + Parakeet + more).

**Local LLM for the cleanup pass:** sweet spot = 3–4B instruct, 4-bit, via MLX/Ollama. Qwen3-4B (thinking off) or Gemma 3 4B → 60–100+ tok/s on M3/M4 ⇒ **~0.5–1.5s per paragraph** (VoiceInk community reports ~0.6s; their guidance: >2s means switch models). Prefer "return only rewritten text" over JSON; if structure is needed, use constrained decoding (GBNF/llguidance) or Apple **Foundation Models** `@Generable` guided generation (~3B on-device model, iOS 26+/M1+, free, typed output — workable for constrained cleanup, brittle for open-ended).

## 6. iPhone delivery — the real options

- **Hard constraint: keyboard extensions have no mic access (ever, even with Full Access) and a ~48–80MB memory ceiling.** All dictation keyboards use the Wispr "session bounce": keyboard mic button → main app opens audio session → capture + ASR in the main app → text back to keyboard via App Group. WhisperBoard (OSS) proves the local-ASR variant.
- **iPhones run great local ASR now:** Apple SpeechTranscriber on iOS 26 (easiest, ~2% WER, streaming, no bundled model), WhisperKit large-v3-turbo (real-time on iPhone 13+), Parakeet v3 CoreML (battery-cheap). The constraint is *delivery*, not capability.
- **Action Button / App Intents:** a `DictateIntent` gets Action Button, Back Tap, lock screen, Control Center, Siri, widgets — output to clipboard/share sheet (no cross-app insertion outside a keyboard).
- **PWA (what onlyvoice-web is):** works for tap-record-transcribe in a tab; but standalone-PWA mic handling is flaky, no background recording, Web Speech API broken in installed PWAs. Fine as a utility; dead end as a system-feeling tool.

## 7. Your prior work — what exists and what to keep

### `onlyvoice` (Electron, Nzim01/onlyvoice, ~17k LOC, runnable)
Two products in one repo: OnlyVoice (the dictation loop — feature-complete, in active use) + Meridian (~9k LOC context-layer experiment, irrelevant here). Pipeline: `Cmd+Shift+V` → hidden-BrowserWindow MediaRecorder (16kHz mono webm/opus) → optional OpenAI Realtime live preview → batch `gpt-4o-mini-transcribe` → `gpt-4o-mini` polish → SQLite + side-by-side UI with editable polished pane. **No auto-insertion into other apps** — results are copy-paste.

**Salvage (high value):**
- `src/services/OpenAIService.ts` — versioned polish prompts w/ prompt-injection guard, A/B rotation, token scaling. The crown jewels; provider-agnostic.
- `scripts/eval-polish/` — deterministic scorers + LLM entailment judge + position-bias-corrected pairwise eval, hard fixtures. Zero app coupling; copies into any successor.
- Never-lose-audio pattern: failed-recording recovery to disk, retry-across-restart (`src/main/index.ts:437-455`).
- Two-track design (disposable live preview / authoritative batch), `recorder.html` capture trick, `TranscriptProcessor`/`RecordingSession` seams (unit-tested).
- `docs/whisper-confidence-scoring.md` — unshipped spec for hallucination flagging via `avg_logprob`/`no_speech_prob`. Known gap: polish LLM will fluently rewrite an ASR hallucination on silence. First fix in any successor.

**Throwaway:** `IPCHandlers.ts` (1,500-line god object, self-flagged), all of Meridian, committed build artifacts, dead `App.tsx`.

### `onlyvoice-web` (Next.js 16 PWA, nkanyi-so/onlyvoice-web, ~5k LOC, built in 2 days, was live on Vercel + verified on a real iPhone)
Recorder PWA → `/api/transcribe` (OpenAI `gpt-4o-mini-transcribe`) → same six polish actions → Upstash Redis history (30-day TTL, 50 entries) + Neon Postgres users/usage. Invite-only multi-user JWT auth, offline IndexedDB queue (retry 5xx only), admin usage dashboard. Audio never persisted server-side.

**Salvage:** the prompts file (same jewels), `useRecorder.ts`+`audio.ts` (the mobile-Safari knowledge: no sampleRate constraint, ext-from-actual-mimeType, gesture-scoped AudioContext, wake lock, size-cap-with-salvage), offline queue, clean `proxy.ts` auth gate, BUILD.md gotchas sections.

**Issues found:** ⚠️ live 164-char OpenAI key in `.env.local` (rotate if retiring); `.env.example`/docs stale; zero tests; STT hardcoded to OpenAI with no provider seam.

### `life-os` (where the privacy decision actually lives)
`packages/core/src/engine/transcribe.ts`: Deepgram Nova-3 + keyterms + `mip_opt_out=true`, comment claiming "Deepgram's default is already zero-retention" — **now wrong** (MIP default persists audio + trains; the opt-out flag is doing real work, keep it). Its `env.ts` has the `STT_PROVIDER`/`STT_MODEL` pluggable shape onlyvoice-web lacks.

## 8. If starting from scratch today (recommended architecture)

**Principle:** local-first on the Mac (zero marginal cost, hard privacy, offline), thin cloud only where the platform forces it (iPhone PWA).

**Mac (the primary tool):**
- **ASR:** Parakeet TDT v3 on ANE (fast, tiny) with Whisper large-v3-turbo fallback for noisy/accented audio; or Apple SpeechTranscriber if on macOS 26 and English-only is acceptable. Confidence gating per the whisper-confidence spec.
- **Cleanup:** local Qwen3-4B/Gemma-3-4B via Ollama/MLX (~0.5–1.5s/paragraph) — port the v3-candidate polish prompt and the eval harness. Optional BYOK cloud LLM for heavy actions (email draft) — text only, never audio.
- **UX:** global hold-to-talk hotkey; insertion via clipboard-paste-restore with AX-direct fallback (the VoiceInk/Handy pattern) — this is the piece `onlyvoice` never had and is most of the "Wispr feel."
- **Shell decision (open):** ① fork **Handy** (MIT, Rust/Tauri — hotkey/capture/insertion/local-ASR already done; add the polish layer) vs ② evolve the existing Electron app (TS comfort, keep the working code; add insertion + swap ASR local) vs ③ new native Swift (best platform fit, new language).
- **Context awareness, the local way:** frontmost-app detection for tone presets; selected-text via AX. All local, nothing uploaded.

**iPhone (secondary):**
- Near-term: revive `onlyvoice-web` with a provider seam (port life-os `STT_PROVIDER` shape); if changing providers, Groq whisper-turbo + self-serve ZDR ($0.04/hr) or stay on OpenAI (fine: no training, 30-day abuse logs, transcription endpoints ZDR-eligible). Rotate the exposed key either way.
- Later, if PWA friction grates: small SwiftUI app with SpeechTranscriber + App Intent (Action Button → dictate → clipboard), optionally a thin keyboard with the session-bounce. On-device ASR on iPhone is genuinely good now.

**Cost picture:** Mac pipeline $0/month forever. iPhone via Groq ≈ $1–2/month at heavy personal use. Wispr Pro is $144/yr.

## 9. Open decisions before building

1. Mac shell: fork Handy vs evolve Electron vs new Swift app.
2. macOS version floor (SpeechTranscriber + Foundation Models need macOS 26).
3. How much context awareness v1 needs (app-detection tone presets are cheap; AX selected-text is medium; screenshot+OCR is heavy).
4. iPhone: revive PWA now vs go straight to native.
5. Whether the Mac app and phone flow share history (adds a sync/server component to an otherwise serverless design).
