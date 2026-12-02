// The pill: shown while a take is recorded and worked on. It lets clicks
// through to whatever is under it, except in the two states that carry a
// button ("Try again", "Undo").
import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import type { LevelName } from "../lib/api";
import { clock } from "../lib/format";
import "./pill.css";

const BAR_COUNT = 18;

export type Phase =
  | "idle"
  | "listening"
  | "writing" // turning audio into words
  | "cleaning"
  | "rewriting"
  | "inserted"
  | "ready" // a long take, waiting in the window
  | "saved"
  | "trouble"
  | "discarded";

const TAGS: Record<LevelName, string> = {
  as_spoken: "As spoken",
  clean: "Clean",
  rewrite: "Rewrite",
};

function Check() {
  return (
    <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
      <path
        d="M3.5 8.5 l3 3 l6 -7"
        fill="none"
        stroke="#8CC79A"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

/** Everything the pill draws, as plain values. */
export type PillFace = {
  phase: Phase;
  level: LevelName;
  elapsed: number;
  bars: number[];
  paused: boolean;
  /** True after a tap: the hotkey has to be pressed again to finish. */
  handsFree: boolean;
  notice: string | null;
  insertedInto: string | null;
  readyLength: number;
  canUndo: boolean;
};

/** The pill itself, with no wiring: the same markup for every state. */
export function PillView({
  face,
  onTryAgain,
  onUndo,
}: {
  face: PillFace;
  onTryAgain: () => void;
  onUndo: () => void;
}) {
  const { phase, level, paused } = face;
  if (phase === "idle") return null;

  const working =
    phase === "writing" || phase === "cleaning" || phase === "rewriting";
  let under: string | null = face.notice;
  if (under === null && phase === "listening") {
    if (paused) under = "⌥P to carry on";
    else if (level === "rewrite") under = "text of this take will go to Claude";
    else
      under = face.handsFree
        ? "esc to discard · ⌥ Space to finish"
        : "esc to discard · let go to finish";
  }

  return (
    <div className="pillwrap">
      <div className="pill" role="status">
        {phase === "listening" && (
          <>
            <span
              className={`pill-dot ${paused ? "pill-dot-paused" : "pill-dot-live"}`}
              aria-hidden="true"
            />
            <div
              className={paused ? "pill-bars pill-bars-flat" : "pill-bars"}
              aria-hidden="true"
            >
              {face.bars.map((v, i) => (
                <span key={i} style={{ height: `${4 + v * 18}px` }} />
              ))}
            </div>
            {paused && <span>Paused</span>}
            <span className="pill-time">{clock(face.elapsed)}</span>
            <span className={`pill-tag pill-tag-${level}`}>{TAGS[level]}</span>
          </>
        )}
        {working && (
          <>
            <div className="pill-bars pill-bars-flat" aria-hidden="true">
              {face.bars.map((_, i) => (
                <span key={i} />
              ))}
            </div>
            <span>
              {phase === "writing"
                ? "Writing it down"
                : phase === "cleaning"
                  ? "Cleaning up"
                  : "Rewriting"}
            </span>
          </>
        )}
        {phase === "inserted" && (
          <>
            <Check />
            <span>
              {face.insertedInto ? `In ${face.insertedInto}` : "Inserted"}
            </span>
          </>
        )}
        {phase === "ready" && (
          <>
            <Check />
            <span>Ready to read</span>
            <span className="pill-time">{clock(face.readyLength)}</span>
          </>
        )}
        {phase === "saved" && (
          <>
            <Check />
            <span>Saved</span>
          </>
        )}
        {phase === "trouble" && (
          <>
            <span className="pill-dot pill-dot-trouble" aria-hidden="true" />
            <span>Your audio is safe</span>
            <button className="pill-button" onClick={onTryAgain}>
              Try again
            </button>
          </>
        )}
        {phase === "discarded" && (
          <>
            <span className="pill-dot pill-dot-gone" aria-hidden="true" />
            <span>Discarded</span>
            <button
              className="pill-button"
              onClick={onUndo}
              disabled={!face.canUndo}
            >
              Undo
            </button>
          </>
        )}
      </div>
      {under !== null && <div className="pill-under">{under}</div>}
    </div>
  );
}

export default function Pill() {
  const [phase, setPhase] = useState<Phase>("idle");
  const [level, setLevel] = useState<LevelName>("clean");
  const [elapsed, setElapsed] = useState<number>(0);
  const [bars, setBars] = useState<number[]>(() =>
    Array<number>(BAR_COUNT).fill(0.05),
  );
  const [paused, setPaused] = useState<boolean>(false);
  const [handsFree, setHandsFree] = useState<boolean>(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [troubleId, setTroubleId] = useState<string | null>(null);
  const [discardedId, setDiscardedId] = useState<string | null>(null);
  const [insertedInto, setInsertedInto] = useState<string | null>(null);
  const [readyLength, setReadyLength] = useState<number>(0);
  const startRef = useRef<number>(0);
  const pausedAtRef = useRef<number>(0);
  const noticeTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    let cancelled = false;
    const off: Array<() => void> = [];
    const keep = (u: () => void) => (cancelled ? u() : off.push(u));
    (async () => {
      keep(
        await listen<string>("ov://state", (e) => {
          switch (e.payload) {
            case "recording":
              startRef.current = Date.now();
              // Reset now, or the last take's time shows until the first tick.
              setElapsed(0);
              setPaused(false);
              setHandsFree(false);
              setTroubleId(null);
              setInsertedInto(null);
              setDiscardedId(null);
              setBars(Array<number>(BAR_COUNT).fill(0.05));
              setPhase("listening");
              break;
            case "discarded":
              setDiscardedId(null);
              setPhase("discarded");
              break;
            case "transcribing":
              setPhase("writing");
              break;
            case "polishing":
              setPhase("cleaning");
              break;
            case "rewriting":
              setPhase("rewriting");
              break;
            case "idle":
              // Only say where the words went when that is known.
              setPhase((p) =>
                p === "trouble" ||
                p === "inserted" ||
                p === "ready" ||
                p === "discarded"
                  ? p
                  : "saved",
              );
              break;
          }
        }),
      );
      keep(
        await listen<LevelName>("ov://take-level", (e) => setLevel(e.payload)),
      );
      keep(await listen("ov://hands-free", () => setHandsFree(true)));
      keep(
        await listen<boolean>("ov://paused", (e) => {
          if (e.payload) {
            pausedAtRef.current = Date.now();
          } else if (pausedAtRef.current) {
            // Shift the start so the clock counts recorded time only.
            startRef.current += Date.now() - pausedAtRef.current;
            pausedAtRef.current = 0;
          }
          setPaused(e.payload);
        }),
      );
      keep(
        await listen<{ recording_id: string }>("ov://discarded", (e) => {
          // Arrives once the take is safely closed on disk; Undo needs it.
          setDiscardedId(e.payload.recording_id);
        }),
      );
      keep(
        await listen<number>("ov://level", (e) => {
          const loudness = Number.isFinite(e.payload)
            ? Math.min(1, e.payload * 6)
            : 0;
          setBars((b) => [...b.slice(1), loudness]);
        }),
      );
      keep(
        await listen<{ app: string | null }>("ov://inserted", (e) => {
          setInsertedInto(e.payload.app);
          setPhase("inserted");
        }),
      );
      keep(
        await listen<{ duration_secs: number }>("ov://ready", (e) => {
          setReadyLength(e.payload.duration_secs);
          setPhase("ready");
        }),
      );
      keep(
        await listen<{ recording_id: string }>("ov://fault", (e) => {
          setTroubleId(e.payload.recording_id);
          setPhase("trouble");
        }),
      );
      keep(
        await listen<string>("ov://notice", (e) => {
          // A short line under the pill; it fades and never blocks.
          setNotice(e.payload);
          window.clearTimeout(noticeTimer.current);
          noticeTimer.current = window.setTimeout(() => setNotice(null), 4000);
        }),
      );
    })();
    return () => {
      cancelled = true;
      off.forEach((u) => u());
    };
  }, []);

  useEffect(() => {
    if (phase !== "listening" || paused) return;
    const t = window.setInterval(
      () => setElapsed((Date.now() - startRef.current) / 1000),
      250,
    );
    return () => window.clearInterval(t);
  }, [phase, paused]);

  const tryAgain = async () => {
    if (!troubleId) return;
    // Phase first: if it fails again at once, that event must not be
    // overwritten by this hopeful state after the await.
    setPhase("writing");
    await invoke("ui_retry", { id: troubleId }).catch(() => {});
  };

  const undoDiscard = async () => {
    if (!discardedId) return;
    const id = discardedId;
    setDiscardedId(null);
    setPhase("writing");
    await invoke("ui_recover_discarded", { id }).catch(() => setPhase("saved"));
  };

  return (
    <PillView
      face={{
        phase,
        level,
        elapsed,
        bars,
        paused,
        handsFree,
        notice,
        insertedInto,
        readyLength,
        canUndo: discardedId !== null,
      }}
      onTryAgain={tryAgain}
      onUndo={undoDiscard}
    />
  );
}
