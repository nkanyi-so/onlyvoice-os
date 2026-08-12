# Polish gate — fidelity calibration

Threshold for `ContentDiverged` in `crates/ov-polish/src/gate.rs`, chosen from
this user's real history rather than intuition. Reproduce with:

```sh
python3 scripts/calibrate_fidelity.py \
  ~/Library/Application\ Support/com.onlyvoice.app/onlyvoice.db
```

## Recorded run — 2026-08-12

```
polishes scored: 101 (clean 95, gate-flagged 6)
CLEAN   min=19.5%  p5=31.1%  median=47.1%  max=82.2%
FLAGGED 9.3% [leaked formatting, length lo], 30.6% [leaked formatting], 32.0% [leaked formatting], 34.7% [leaked formatting], 42.6% [looked cut off], 52.0% [lost your voice]

threshold 14.5% → false positives on clean polishes: 0
margin below lowest legitimate polish:  +5.0 points
margin above worst content divergence: +5.2 points
```

The 9.3% row is the production failure that motivated the scorer: a dictated
request for three messages that the model executed instead of tidying. The
other flagged rows tripped different scorers (markdown leak, truncation) and
score normally on fidelity, which is why the threshold is set against the
clean minimum and the divergence case, not against "all flagged".

Unigram bag-of-words was measured first and does **not** separate: the
executed messages reused the speaker's vocabulary (47% unigram recall vs a
52% clean minimum). Phrasing — adjacent word pairs — is the signal.
