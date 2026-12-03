# OnlyVoice

[![CI](https://github.com/nkanyi-so/onlyvoice-os/actions/workflows/ci.yml/badge.svg)](https://github.com/nkanyi-so/onlyvoice-os/actions/workflows/ci.yml)

Voice dictation for macOS that stays on your Mac. Hold `⌥ Space`, speak, let
go: your words land at the cursor in whatever app you were typing in. A long
take opens in a window first, so you can read it before sending it anywhere.

Recording, transcription and storage all happen on this machine. Audio is
written to disk as you speak, so a crash or a force-quit loses at most the
last 10 seconds, never the take. Audio never leaves the Mac.

![The main window: a list of takes and one sheet with the text](docs/screenshots/main-light.png)

![The pill in each of its states](docs/screenshots/pill-states.png)

The pictures are taken from the running app on made-up sample takes.

## The three levels

Every take can be read at three levels, picked with the dial above the text.

| Level | What it is | Where it runs |
|---|---|---|
| As spoken | The transcript, exactly as heard | This Mac |
| Clean | Fillers and false starts removed, punctuation fixed | This Mac (Ollama) |
| Rewrite | Restructured and tightened by a stronger model | Anthropic's API, text only |

Rewrite is the one thing that uses the network. It sends the text of one
take, never audio, and only when you ask: hold `⇧` with the hotkey, press
"Rewrite this take" in the window, or make Rewrite the default in settings.
It needs your own Anthropic API key, kept in the macOS Keychain. Without a
key, or with Rewrite switched off, nothing is sent and Clean is used. Each
rewrite is checked before it is used; one that fails the check is set aside
and the take stays at Clean.

## What you need

- An Apple-silicon Mac on macOS 14 or later.
- [Rust](https://rustup.rs) 1.88 or later and Node 22 (20.19 or later also
  works), to build it. CI pins Rust 1.88.0 and Node 22.
- Xcode Command Line Tools (`xcode-select --install`) and CMake
  (`brew install cmake`): the speech engine is compiled from C++.
- [Ollama](https://ollama.com) with one small model, for Clean:
  `ollama pull qwen3:4b-instruct`. Without Ollama the app still works; takes
  come out as the transcript with only hesitation sounds removed.
- About 1.2 GB of disk for the speech models, plus the Ollama model.
- Optional: an Anthropic API key, for Rewrite. Paste it under
  Settings → Advanced.

On first run macOS asks for the microphone and for Accessibility (needed to
paste into other apps). Without Accessibility the text is left on the
clipboard instead.

## From a clean checkout

```sh
git clone https://github.com/nkanyi-so/onlyvoice-os.git && cd onlyvoice-os
npm install

# 1. Get the speech models (checksums are verified after download).
cargo build --release -p ov-bench
./target/release/ov_bench \
  --models-dir "$HOME/Library/Application Support/com.onlyvoice.app/models" \
  --download

# 2. Get the local model for Clean.
ollama pull qwen3:4b-instruct

# 3. Run it.
npm run tauri dev
```

The app lives in the menu bar. If the menu bar is full, macOS hides the
icon behind the notch; opening the app again brings up its window.
`⌥ Space` held is hold-to-talk; tapped, it starts a take that runs until you
tap again. `Esc` discards a take (it can be brought back for a day).

To build the app bundle: `npm run tauri build`.

## Checks

```sh
npm run build              # the Rust app embeds the built frontend, so this comes first
cargo test --workspace     # includes a real kill -9 recovery test
cargo clippy --workspace --all-targets -- -D warnings
npx tsc --noEmit
```

Tests that need the real models are skipped by default; [VERIFY.md](VERIFY.md)
says how to run them and what each claim in this README rests on.

To look at the app without your own words in it, run it on sample takes:

```sh
cargo run -p ov-bench --bin ov_demo_data -- /tmp/onlyvoice-demo "$(date -v0H -v0M -v0S +%s)"
ONLYVOICE_DEMO_DIR=/tmp/onlyvoice-demo npm run tauri dev
```

A demo run keeps its own database in that folder and does not touch the
Keychain. It works in development builds only; a built app ignores the
variable.

## Layout

| Path | What |
|---|---|
| `crates/ov-audio` | Crash-safe capture: fsync'd 10 s chunks, recovery tested with a real `kill -9` |
| `crates/ov-store` | The SQLite database: recordings, transcripts, polishes, word fixes, settings |
| `crates/ov-asr` | On-device speech engines (Whisper large-v3-turbo, Parakeet TDT v3), pinned model checksums, the confidence check |
| `crates/ov-polish` | Clean over loopback Ollama, the Rewrite client for the Anthropic API, and the checker both go through |
| `crates/ov-mac` | macOS pieces: pasting with clipboard restore, typing fallback, secure-input guard, sleep observer, Keychain |
| `crates/ov-bench` | Command-line tools: `ov_bench` (model download, accuracy benchmark), `ov_compare`, `ov_transcribe`, `ov_record_fixture`, `ov_demo_data` |
| `src-tauri` | The app itself: hotkey, recording lifecycle, delivery, launch recovery, the commands the UI calls |
| `src/window` | The main window: sidebar of takes, the sheet, settings |
| `src/pill` | The pill shown while recording |
| `src/lib`, `src/ui`, `src/styles` | Shared types and calls, small components, colours and type |
| `design-reference/2026-12` | The mockups and icon the UI is built from |
| `docs/` | Research, benchmarks, the December audit, screenshots |

The product spec is [SPEC.md](SPEC.md) and the decisions behind it are in
[DECISIONS.md](DECISIONS.md).

## Licence

MIT — see [LICENSE](LICENSE). Third-party credits are in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
