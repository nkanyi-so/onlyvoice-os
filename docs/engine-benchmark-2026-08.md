# Engine benchmark — 2026-08-12

Settles DECISIONS #6 and VERIFY §2's "the shipped default engine is the
benchmark winner; result recorded in the repo". The previous default
(Parakeet int8) was never measured — it was an assumption carried from the
research phase, and measuring reversed it.

Method: `crates/ov-bench` (`ov_compare`) transcribes the author's own recordings
with each installed engine. Ground truth is scarce, so three signals are used
together. The strongest is the **term scorecard**: every correction the author
has made in the review window is a known-correct answer, so counting how often
each engine produces the canonical form versus the mis-heard one measures
exactly the complaint that prompted this work. Stylistic edits are filtered
out — only vocabulary items (proper nouns, long rare terms) are scored.

Reproduce:

```sh
./target/release/ov_compare \
  --db "$HOME/Library/Application Support/com.onlyvoice.app/onlyvoice.db" \
  --models-dir "$HOME/Library/Application Support/com.onlyvoice.app/models" \
  --recordings "$HOME/Library/Application Support/com.onlyvoice.app/recordings" \
  --max-minutes 30
```

Real names, phrases and recording ids in this document have been replaced
with neutral stand-ins ("Product A", "Name A", "CODE-1", "phrase 1"). The
counts in the table are unchanged. One figure in the prose below was corrected to
match the table: the first engine mis-heard *Product A* five times, not three.

## Result — 20 recordings, 31.3 minutes of real speech

```
How often each engine produced the form you actually meant.

term                     parakeet-tdt-0.6b-v3-int8 whisper-large-v3-turbo-q5
Product A                     0 right / 2 wrong      1 right / 0 wrong
Product A (two words)         0 right / 2 wrong      0 right / 0 wrong
Product A (capitalised)       0 right / 1 wrong      0 right / 0 wrong
phrase 1                      0 right / 3 wrong      0 right / 3 wrong
common word 1                 1 right / 0 wrong      1 right / 0 wrong
Name A                       14 right / 0 wrong     13 right / 0 wrong
Product B                     0 right / 3 wrong      0 right / 0 wrong
Product B (lower case)        0 right / 3 wrong      0 right / 0 wrong
CODE-4                        0 right / 0 wrong      1 right / 0 wrong
CODE-4B                       0 right / 0 wrong      1 right / 0 wrong
CODE-1                        1 right / 0 wrong      3 right / 0 wrong
CODE-2                        1 right / 0 wrong      2 right / 0 wrong
CODE-4 (repeat)               0 right / 0 wrong      1 right / 0 wrong
phrase 2                      0 right / 2 wrong      0 right / 2 wrong
Language A                    0 right / 1 wrong      0 right / 1 wrong
label 1                       0 right / 2 wrong      0 right / 3 wrong
label 2                       0 right / 1 wrong      0 right / 1 wrong
Product C                     3 right / 0 wrong      3 right / 0 wrong
phrase 3                      0 right / 1 wrong      0 right / 3 wrong
phrase 4                     0 right / 32 wrong     0 right / 33 wrong
common word 2                1 right / 28 wrong     1 right / 28 wrong

TOTAL                       21 right / 81 wrong    27 right / 74 wrong

══ DISAGREEMENT ════════════════════════════════════════════
engines differ on 8.8% of words (430 of 4880)

most-divergent recordings (judge these by ear if the scorecard is close):
  14% — recording 1
  12% — recording 2
  12% — recording 3

══ SPEED ═══════════════════════════════════════════════════
parakeet-tdt-0.6b-v3-int8       8.7x realtime   (1878s of audio in 216s)
whisper-large-v3-turbo-q5      12.3x realtime   (1878s of audio in 153s)

```

## Short-dictation latency (the insert path)

| recording | Parakeet | Whisper |
|---|---|---|
| 26.5s | 5.9s (4.5x) | **2.0s (13.4x)** |
| 27.5s | 1.9s (14.6x) | **1.7s (16.2x)** |
| 22.7s | **1.2s (18.3x)** | 1.5s (15.1x) |

Comparable on short clips; both sit inside the delivery budget.

## Decision: Whisper large-v3-turbo-q5

Three reasons, in order of weight:

1. **Vocabulary accuracy** — 27 right / 74 wrong vs Parakeet's 21 / 81. On the
   terms that actually prompted the complaint the gap is one-sided: Parakeet
   produced the mis-heard form of *Product B* six times and *Product A* five
   times, Whisper never did; Whisper got the project codes (CODE-1, CODE-2,
   CODE-4, CODE-4B) right 8 times to Parakeet's 2.
2. **The dictionary only works with Whisper.** `transcribe-rs` exposes no
   biasing hook for Parakeet at all, so the entire learned-vocabulary feature
   is inert on it. This alone would decide it.
3. **Speed** — 12.3x vs 8.7x realtime on long memos; a wash on short ones.

Parakeet remains selectable in Settings. Both engines share the correction
pass, so learned vocabulary applies either way — but only Whisper gets the
recognition-time hint.

## Caveats, honestly

- The scorecard counts corpus-wide term frequency, not per-utterance
  alignment, so it measures tendency rather than exact error rate. It is
  directionally strong, not a WER figure.
- 8.8% of words differ between the engines; the three most divergent
  recordings are listed above if a human wants to adjudicate by ear.
- Neither local engine matches frontier cloud ASR on hard audio. This closes
  the names-and-jargon gap, which is where the measured errors were.
