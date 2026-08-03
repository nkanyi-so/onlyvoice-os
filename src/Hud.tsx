// The HUD pill (design surface 01): a floating capsule shown while recording.
// States: recording → transcribing → inserting/done, plus the error state
// ("never says 'failed'. the file exists."). Click-through except in error.
import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import "./Hud.css";

const BAR_COUNT = 24;

type Phase = "recording" | "transcribing" | "polishing" | "inserted" | "done" | "error" | "idle";

export default function Hud() {
  const [phase, setPhase] = useState<Phase>("idle");
  const [elapsed, setElapsed] = useState(0);
  const [bars, setBars] = useState<number[]>(Array(BAR_COUNT).fill(0.05));
  const [flag, setFlag] = useState<string | null>(null);
  const [faultId, setFaultId] = useState<string | null>(null);
  const [insertedInto, setInsertedInto] = useState<string | null>(null);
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
            setFaultId(null);
            setInsertedInto(null);
            setPhase("recording");
          } else if (e.payload === "transcribing") {
            setPhase("transcribing");
          } else if (e.payload === "polishing") {
            setPhase("polishing");
          } else if (e.payload === "idle") {
            // "inserted" only if an actual insert happened; otherwise the
            // text went to review/clipboard — say "Saved", never lie.
            setPhase((p) => (p === "error" || p === "inserted" ? p : "done"));
          }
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
    if (phase !== "recording") return;
    const t = window.setInterval(
      () => setElapsed((Date.now() - startRef.current) / 1000),
      250,
    );
    return () => window.clearInterval(t);
  }, [phase]);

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
        ) : (
          <>
            <span className={`dot dot-${phase}`} />
            <div className="wave" aria-hidden>
              {bars.map((v, i) => (
                <span
                  key={i}
                  style={{ height: `${4 + v * 22}px` }}
                  className={phase === "recording" ? "" : "wave-quiet"}
                />
              ))}
            </div>
            <span className="label">
              {phase === "recording" && (
                <>
                  Listening<span className="time">{mm}:{ss}</span>
                </>
              )}
              {phase === "transcribing" && "Transcribing"}
              {phase === "polishing" && "Polishing"}
              {phase === "inserted" &&
                (insertedInto ? `Inserted into ${insertedInto}` : "Inserted")}
              {phase === "done" && "Saved"}
            </span>
          </>
        )}
      </div>
      {flag && <div className="flag">{flag}</div>}
    </div>
  );
}
