> **Superseded 2026-12-02.** This is the brief the first design came from. The current design is `design-reference/2026-12/`; the Actions menu, tone presets and two-pane review described below no longer exist.

# Design brief — paste into Claude Design (claude.ai/design)

Design the interface for **OnlyVoice**, a personal macOS voice-dictation app for a single power user — a full-stack engineer in South Africa who dictates into Slack, the Cursor code editor, browsers, and notes all day, and records long thinking-out-loud memos (5–20 minutes) that get polished into clean prose. The product's soul: an instrument you trust completely — it protects your words (recordings can never be lost, audio never leaves the machine) and stays out of your way. The feel should be calm, precise, quiet confidence — closer to a beautifully-machined tool than a chatty AI product. No mascots, no gradients-everywhere AI kitsch. Dark and light mode both first-class.

There are four surfaces to design:

1. **The HUD pill** — a small floating capsule that appears while recording (bottom-center of screen). It shows: a live waveform, elapsed time, a subtle state color (recording / transcribing / inserting), and a tiny flag when the mic input changes or disk is low. It must read at a glance and never feel like an interruption. Design its states: idle-appearing, recording (short dictation), long-memo mode, transcribing, error ("audio saved — transcription will retry").

2. **The review window** — appears after long recordings. Two panes: raw transcript (with low-confidence words subtly flagged, e.g. dotted underline) and polished text (editable). Primary actions: Insert into previous app, Copy, and an Actions menu (Summary, Key Points, Action Items, Title, Email Draft). A small provenance line shows which model polished it and how long things took. Content texture to use in mockups: a rambling spoken standup update about a Python backend deploy being turned into crisp prose; an email draft to a colleague named Thandi; a memo mentioning Johannesburg load-shedding schedules — real, personal, South African texture, not lorem ipsum.

3. **The history browser** — searchable list of past recordings (title, date, duration, first line), with a detail view offering re-polish, re-transcribe, and per-recording delete. Retention settings live here (transcripts kept forever, audio 90 days — both adjustable). Should feel like a trustworthy archive, not a feed.

4. **The menu-bar dropdown + settings** — menu-bar icon states (idle / recording / attention), a compact dropdown (last 3 recordings, toggle for long-memo mode, open history/settings), and a settings surface covering: hotkey remapping, insert-vs-review threshold slider, dictionary (personal names & jargon list), per-app tone presets (e.g. Slack → casual, Mail → formal), model choices, and a "Network" panel that proudly shows the default-deny posture (every allowed connection listed, audio marked "never leaves this Mac").

Audience is one expert developer — information density is welcome, onboarding fluff is not. Typography-led, San-Francisco-native feel; motion minimal and `prefers-reduced-motion`-respecting. The one emotional note to hit everywhere: *your words are safe here.*
