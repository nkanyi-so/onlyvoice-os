#!/usr/bin/env python3
"""Calibrate the polish gate's bigram-fidelity threshold against real history.

Mirrors `crates/ov-polish/src/gate.rs::word_seq` / `bigram_fidelity` exactly.
Reads the local database read-only and prints the distribution of legitimate
polishes versus gate-flagged ones, so the threshold is chosen from evidence
rather than intuition. No content is printed — only scores.

    python3 scripts/calibrate_fidelity.py \\
        ~/Library/Application\\ Support/com.onlyvoice.app/onlyvoice.db
"""
import sqlite3
import sys

# gate.rs: MIN_BIGRAM_FIDELITY / FIDELITY_MIN_WORDS
THRESHOLD = 0.145
MIN_WORDS = 12


def word_seq(text: str) -> list[str]:
    """Mirror of gate.rs word_seq(): lowercase, keep alphanumerics + apostrophe."""
    out = []
    for tok in text.lower().split():
        w = "".join(c for c in tok if c.isalnum() or c == "'")
        if w:
            out.append(w)
    return out


def fidelity(raw: str, polished: str) -> float | None:
    rw, pw = word_seq(raw), word_seq(polished)
    if len(rw) < MIN_WORDS:
        return None
    raw_bg = set(zip(rw, rw[1:]))
    if not raw_bg:
        return None
    return len(raw_bg & set(zip(pw, pw[1:]))) / len(raw_bg)


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__)
        return 2
    conn = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
    rows = conn.execute(
        "SELECT t.text, p.text, COALESCE(p.gate_issues,'') "
        "FROM transcripts t JOIN polishes p ON p.transcript_id = t.id"
    ).fetchall()

    clean, flagged = [], []
    for raw, pol, issues in rows:
        f = fidelity(raw, pol)
        if f is None:
            continue
        (flagged if issues else clean).append((f, issues))
    clean.sort()
    flagged.sort()

    print(f"polishes scored: {len(clean) + len(flagged)} "
          f"(clean {len(clean)}, gate-flagged {len(flagged)})")
    if clean:
        vals = [f for f, _ in clean]
        print(f"CLEAN   min={vals[0]:.1%}  p5={vals[len(vals)//20]:.1%}  "
              f"median={vals[len(vals)//2]:.1%}  max={vals[-1]:.1%}")
    if flagged:
        print("FLAGGED " + ", ".join(f"{f:.1%} [{i[:28]}]" for f, i in flagged))

    false_pos = [f for f, _ in clean if f < THRESHOLD]
    print(f"\nthreshold {THRESHOLD:.1%} → false positives on clean polishes: "
          f"{len(false_pos)}")
    if clean and flagged:
        # The gap that matters: lowest legitimate polish vs the worst
        # fidelity failure. Other flagged rows tripped different scorers
        # (markdown, truncation) and can legitimately score high here.
        worst_clean = min(f for f, _ in clean)
        worst_diverged = min(f for f, _ in flagged)
        print(f"margin below lowest legitimate polish:  "
              f"{(worst_clean - THRESHOLD) * 100:+.1f} points")
        print(f"margin above worst content divergence: "
              f"{(THRESHOLD - worst_diverged) * 100:+.1f} points")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
