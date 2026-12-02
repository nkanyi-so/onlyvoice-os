// The HUD pill (design surface 01): a floating capsule shown while recording.
// States: recording → transcribing → inserting/done, plus the error state
// ("never says 'failed'. the file exists.") and the discarded state (Esc /
// ⌥⌫ while recording). Click-through except in error and discarded, which
// carry a button.
import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import "./Hud.css";

const BAR_COUNT = 24;

type Phase =
  | "recording"
  | "transcribing"
  | "polishing"
  | "rewriting"
  | "inserted"
  | "done"
  | "error"
  | "discarded"
  | "idle";

export default function Hud() {
  const [phase, setPhase] = useState<Phase>("idle");
  const [elapsed, setElapsed] = useState(0);
  const [bars, setBars] = useState<number[]>(Array(BAR_COUNT).fill(0.05));
  const [flag, setFlag] = useState<string | null>(null);
  const [faultId, setFaultId] = useState<string | null>(null);
  const [insertedInto, setInsertedInto] = useState<string | null>(null);
  const [discardedId, setDiscardedId] = useState<string | null>(null);
  const [paused, setPaused] = useState<boolean>(false);
  // True while the take being recorded will be sent for a Rewrite.
  const [rewriteTake, setRewriteTake] = useState<boolean>(false);
  const pausedAtRef = useRef<number>(0);
  const startRef = useRef<number>(0);
  const flagTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    let cancelled = false;
    const un: Array<() => void> = [];
    const push = (u: () => void) => (cancelled ? u() : un.push(u));
    (async () => {
      push(
        await listen<string>("ov://state", (e) => {
          if (e.payload === "recording") {
            startRef.current = Date.now();
            // Reset now, or the previous take's time shows until the first tick.
            setElapsed(0);
            setPaused(false);
            setFaultId(null);
            setInsertedInto(null);
            setDiscardedId(null);
            setPhase("recording");
          } else if (e.payload === "discarded") {
            setDiscardedId(null);
            setPhase("discarded");
          } else if (e.payload === "transcribing") {
            setPhase("transcribing");
          } else if (e.payload === "polishing") {
            setPhase("polishing");
          } else if (e.payload === "rewriting") {
            setPhase("rewriting");
          } else if (e.payload === "idle") {
            // "inserted" only if an actual insert happened; otherwise the
            // text went to review/clipboard — say "Saved", never lie.
            setPhase((p) => (p === "error" || p === "inserted" ? p : "done"));
          }
        }),
      );
      push(
        await listen<boolean>("ov://paused", (e) => {
          if (e.payload) {
            pausedAtRef.current = Date.now();
          } else if (pausedAtRef.current) {
            // Shift the start so the timer counts recorded time only.
            startRef.current += Date.now() - pausedAtRef.current;
            pausedAtRef.current = 0;
          }
          setPaused(e.payload);
        }),
      );
      push(
        await listen<{ recording_id: string }>("ov://discarded", (e) => {
          // Arrives once the take is safely closed on disk; Undo needs it.
          setDiscardedId(e.payload.recording_id);
        }),
      );
      push(
        await listen<string>("ov://take-level", (e) => {
          setRewriteTake(e.payload === "rewrite");
        }),
      );
      push(
        await listen<number>("ov://level", (e) => {
          setBars((b) => [...b.slice(1), Math.min(1, e.payload * 6)]);
        }),
      );
      push(
        await listen<{ app: string | null }>("ov://inserted", (e) => {
          setInsertedInto(e.payload.app);
          setPhase("inserted");
        }),
      );
      push(
        await listen<{ recording_id: string }>("ov://fault", (e) => {
          setFaultId(e.payload.recording_id);
          setPhase("error");
        }),
      );
      push(
        await listen<string>("ov://notice", (e) => {
          // Inline flags: input change, disk low. Fade after 4s, never block.
          setFlag(e.payload);
          window.clearTimeout(flagTimer.current);
          flagTimer.current = window.setTimeout(() => setFlag(null), 4000);
        }),
      );
    })();
    return () => {
      cancelled = true;
      un.forEach((u) => u());
    };
  }, []);

  useEffect(() => {
    if (phase !== "recording" || paused) return;
    const t = window.setInterval(
      () => setElapsed((Date.now() - startRef.current) / 1000),
      250,
    );
    return () => window.clearInterval(t);
  }, [phase, paused]);

  const mm = Math.floor(elapsed / 60);
  const ss = Math.floor(elapsed % 60)
    .toString()
    .padStart(2, "0");

  const retry = async () => {
    if (faultId) {
      // Phase first: a lightning-fast re-fault's error event must not be
      // overwritten by this optimistic state after the await resolves.
      setPhase("transcribing");
      // Server owns the click-through + fault-pin lifecycle to avoid
      // ordering races with a re-fault.
      await invoke("ui_retry", { id: faultId }).catch(() => {});
    }
  };

  const undoDiscard = async () => {
    if (!discardedId) return;
    const id = discardedId;
    setDiscardedId(null);
    setPhase("transcribing");
    await invoke("ui_recover_discarded", { id }).catch(() => setPhase("done"));
  };

  if (phase === "idle") return null;

  return (
    <div className={`pillwrap phase-${phase}`}>
      <div className="pill">
        {phase === "error" ? (
          <>
            <span className="dot dot-error" />
            <span className="label">Audio saved — transcription will retry</span>
            <button className="retry" onClick={retry}>
              Retry now
            </button>
          </>
        ) : phase === "discarded" ? (
          <>
            <span className="dot dot-discarded" />
            <span className="label">Discarded</span>
            <button className="retry" onClick={undoDiscard} disabled={!discardedId}>
              Undo
            </button>
          </>
        ) : (
          <>
            <span
              className={
                phase === "recording" && paused ? "dot dot-paused" : `dot dot-${phase}`
              }
            />
            <div className="wave" aria-hidden>
              {bars.map((v, i) => (
                <span
                  key={i}
                  style={{ height: `${4 + v * 22}px` }}
                  className={phase === "recording" && !paused ? "" : "wave-quiet"}
                />
              ))}
            </div>
            <span className="label">
              {phase === "recording" && (
                <>
                  {paused ? "Paused" : rewriteTake ? "Listening · Rewrite" : "Listening"}
                  <span className="time">{mm}:{ss}</span>
                </>
              )}
              {phase === "transcribing" && "Transcribing"}
              {phase === "polishing" && "Polishing"}
              {phase === "rewriting" && "Rewriting"}
              {phase === "inserted" &&
                (insertedInto ? `Inserted into ${insertedInto}` : "Inserted")}
              {phase === "done" && "Saved"}
            </span>
          </>
        )}
      </div>
      {flag ? (
        <div className="flag" role="status">
          {flag}
        </div>
      ) : (
        phase === "recording" &&
        (rewriteTake ? (
          <div className="hint">text of this take will go to Claude</div>
        ) : (
          <div className="hint">
            <kbd>⌥P</kbd> {paused ? "resume" : "pause"} · <kbd>esc</kbd> discard ·{" "}
            <kbd>⌥⌫</kbd> restart
          </div>
        ))
      )}
    </div>
  );
}
