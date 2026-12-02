# CLAUDE.md — standing instructions for this repo

## What this project is

OnlyVoice: a personal, fully-local voice-dictation tool for macOS (Tauri 2 — Rust core, TypeScript/React UI). Hold a key, speak, polished text lands at the cursor; long memos land in a review window. Audio never leaves the machine; crash-safety of recordings is the core trust requirement. Detail in SPEC.md; landscape research in docs/RESEARCH.md.

## How I work here

- The make-or-break decisions live in DECISIONS.md. **Do not change a `[one-way]`
  decision without asking me first.** If you find yourself needing to, stop and surface it.
- The definition of done lives in VERIFY.md. "Done" means every criterion there holds.
- After any meaningful change, invoke the **reviewer** subagent before considering work
  complete. Its FAIL verdict is binding.
- The two invariants that outrank everything, including deadlines: (1) recorded audio is
  never lost, (2) no audio byte ever leaves this machine. Treat any code path that could
  violate either as a stop-and-ask moment.
- Prior art to port from (never modify those repos): prompts + eval harness from
  `~/Documents/GitHub/onlyvoice`, mobile-recorder knowledge from
  `~/Documents/GitHub/onlyvoice-web`.

## Git identity (do not change)

This repo belongs to the **nkanyi-so** GitHub account, NOT Nzim01 (the
machine's global default). Identity is pinned repo-locally: `user.name`/
`user.email` = nkanyi-so, SSH-signed commits with
`~/.ssh/id_ed25519_nkanyi_so.pub`, remote over the `github-nkanyi-so` SSH
alias. Never push with `gh`-based credentials, never switch the global gh
account for this repo — the SSH alias makes auth automatic.

## Conventions

- **Commits:** Conventional Commits (`feat:`, `fix:`, `chore:`, `test:`, `docs:`).
- **Merges:** squash-merge PRs to keep history clean.
- **Tests:** every behaviour in VERIFY.md has a test. Tests are the gate, not a formality.
- **Style:** Rust — `rustfmt` + `clippy` (deny warnings in CI). TypeScript — strict mode,
  prettier + eslint; explicit types on public surfaces. Python (eval scripts only) —
  type hints, ruff.

## Quality floor (non-negotiable, even on toys)

- Visible keyboard focus on interactive elements; review window fully keyboard-operable.
- `prefers-reduced-motion` respected (HUD + waveform animations included).
- No console errors in normal use; no Rust panics on any user-reachable path.
- UI stays legible in light and dark mode.

## Things I will review by hand regardless of green tests

- Anything touching the SQLite schema or audio chunk format (the source of truth).
- Anything touching capture, chunk-writing, or recovery (the never-lose-audio core).
- Any new network call, dependency, or permission request (the security posture).
- Changes to polish prompts or eval thresholds (the quality floor is easy to erode silently).
- The text-insertion code paths (they run inside every other app I use).
