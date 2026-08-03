// Minimal status window (dev surface). The real four-surface UI from
// design-reference/ lands in the next phase; this exists so recording state,
// transcripts, and notices are visible while the pipeline is exercised.
import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import "./App.css";

type Transcript = {
  recording_id: string;
  text: string;
  flags: string;
  engine: string;
  wall_ms: number;
  audio_secs: number;
};

function App() {
  const [state, setState] = useState<string>("idle");
  const [level, setLevel] = useState<number>(0);
  const [engineLoaded, setEngineLoaded] = useState<boolean>(false);
  const [notices, setNotices] = useState<string[]>([]);
  const [transcripts, setTranscripts] = useState<Transcript[]>([]);

  useEffect(() => {
    const un: Array<() => void> = [];
    (async () => {
      un.push(await listen<string>("ov://state", (e) => setState(e.payload)));
      un.push(await listen<number>("ov://level", (e) => setLevel(e.payload)));
      un.push(await listen<string>("ov://engine", () => setEngineLoaded(true)));
      un.push(
        await listen<string>("ov://notice", (e) =>
          setNotices((n) => [e.payload, ...n].slice(0, 8))
        )
      );
      un.push(
        await listen<Transcript>("ov://transcript", (e) =>
          setTranscripts((t) => [e.payload, ...t].slice(0, 10))
        )
      );
      const status = await invoke<{ recording: boolean; engine_loaded: boolean }>(
        "cmd_status"
      );
      setEngineLoaded(status.engine_loaded);
      if (status.recording) setState("recording");
    })();
    return () => un.forEach((u) => u());
  }, []);

  return (
    <main className="wrap">
      <header>
        <h1>OnlyVoice</h1>
        <span className={`pill pill-${state}`}>{state}</span>
        <span className="engine">{engineLoaded ? "engine ready" : "engine loading…"}</span>
      </header>

      <div className="meter">
        <div className="meter-fill" style={{ width: `${Math.min(level * 300, 100)}%` }} />
      </div>

      <div className="hint">
        Hold <kbd>⌥ Space</kbd> and speak — release to insert. Tap to toggle for
        longer recordings.
      </div>

      <section>
        <h2>Transcripts</h2>
        {transcripts.length === 0 && <p className="dim">Nothing yet.</p>}
        {transcripts.map((t) => (
          <article key={t.recording_id} className="transcript">
            <p>{t.text}</p>
            <footer>
              {t.engine} · {t.audio_secs.toFixed(1)}s audio · {t.wall_ms}ms
              {t.flags !== "[]" && <em> · {t.flags}</em>}
            </footer>
          </article>
        ))}
      </section>

      <section>
        <h2>Notices</h2>
        {notices.length === 0 && <p className="dim">None.</p>}
        <ul>
          {notices.map((n, i) => (
            <li key={i}>{n}</li>
          ))}
        </ul>
      </section>
    </main>
  );
}

export default App;
