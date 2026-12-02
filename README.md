# OnlyVoice

Local-first voice dictation for macOS. Hold `⌥Space`, speak, release — polished
text lands at your cursor in any app. **Audio never leaves this Mac**: capture,
transcription (Whisper large-v3-turbo / Parakeet TDT v3, on-device), and
storage are all local, and a recording is written durably to disk before
anything else is attempted.

Personal tool, built deliberately. The product spec lives in [SPEC.md](SPEC.md),
every make-or-break decision in [DECISIONS.md](DECISIONS.md), the machine-checkable
definition of done in [VERIFY.md](VERIFY.md), and the landscape research that
shaped it all in [docs/RESEARCH.md](docs/RESEARCH.md).

## Layout

| Path | What |
|---|---|
| `crates/ov-audio` | Crash-safe capture: fsync'd 10s chunks, kill-9-tested recovery |
| `crates/ov-store` | Account-scoped SQLite: recordings, transcripts, polishes, settings |
| `crates/ov-asr` | On-device engines, SHA-256-pinned model downloads, confidence gate, WER benchmark |
| `crates/ov-polish` | Local LLM polish over loopback Ollama, with a deterministic checker |
| `crates/ov-bench` | Command-line tools: `ov_bench` (model download, WER benchmark), `ov_compare` (engine comparison), `ov_transcribe`, `ov_record_fixture` |
| `crates/ov-mac` | Text insertion (paste with full clipboard restore → unicode typing), secure-input guard, sleep observer |
| `docs/` | Research, the design brief, benchmarks, the December audit |
| `src-tauri` + `src/` | Menu-bar shell: hotkey, pipeline, launch reconciliation, status UI |
| `design-reference/` | Claude Design export — source of truth for the UI phase |

## Develop

```sh
npm install
npm run tauri dev          # grant mic + Accessibility on first run
cargo test --workspace     # includes a real kill -9 recovery test
cargo clippy --workspace --all-targets -- -D warnings
```

Models download to `~/Library/Application Support/com.onlyvoice.app/models`
after `cargo build --release -p ov-bench`, via
`./target/release/ov_bench --models-dir <dir> --download` (checksums verified). The app itself talks to two hosts: Ollama on `127.0.0.1` for the local polish (Clean), and `api.anthropic.com` for the Rewrite level, which sends the transcript text of one take, never audio, and only when you ask (hold `⇧` with the hotkey, or choose Rewrite in the window). Rewrite needs your own Anthropic API key, kept in the Keychain; without one it is unavailable and Clean is used.

## Licence

MIT — see [LICENSE](LICENSE). Third-party credits are in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
