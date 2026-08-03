// Main window: History (design surface 03), Review (02), Settings (04).
// Every surface states the same fact once, quietly: the recording is already
// on disk, and the audio stays on this Mac.
import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import "./App.css";

type Row = {
  id: string;
  title: string | null;
  started_at_ms: number;
  duration_secs: number;
  status: string;
  faulted: boolean;
  audio_deleted: boolean;
  first_line: string | null;
  engine: string | null;
};

type Detail = {
  row: Row;
  transcript_id: string | null;
  transcript: string | null;
  segments_json: string | null;
  session_dir: string;
};

type Settings = {
  insert_threshold_secs: string;
  audio_retention_days: string;
  asr_engine: string;
  hotkey: string;
  account_name: string;
};

const fmtDur = (s: number) => {
  const m = Math.floor(s / 60);
  const sec = Math.floor(s % 60).toString().padStart(2, "0");
  return `${m}:${sec}`;
};
const fmtDate = (ms: number) =>
  new Date(ms).toLocaleString(undefined, {
    day: "numeric",
    month: "short",
    hour: "2-digit",
    minute: "2-digit",
  });

export default function App() {
  const [view, setView] = useState<"history" | "review" | "settings">("history");
  const [rows, setRows] = useState<Row[]>([]);
  const [search, setSearch] = useState("");
  const [detail, setDetail] = useState<Detail | null>(null);
  const [targetName, setTargetName] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const noticeTimer = useRef<number | undefined>(undefined);

  const flash = useCallback((msg: string) => {
    setNotice(msg);
    window.clearTimeout(noticeTimer.current);
    noticeTimer.current = window.setTimeout(() => setNotice(null), 4000);
  }, []);

  const refresh = useCallback(async (q?: string) => {
    const r = await invoke<Row[]>("ui_list_recordings", {
      search: q ?? null,
      limit: 200,
    }).catch(() => []);
    setRows(r);
  }, []);

  const openDetail = useCallback(async (id: string) => {
    const d = await invoke<Detail>("ui_recording_detail", { id }).catch(() => null);
    if (d) {
      setDetail(d);
      setView("review");
    }
  }, []);

  useEffect(() => {
    refresh();
    let cancelled = false;
    const un: Array<() => void> = [];
    const add = (u: () => void) => (cancelled ? u() : un.push(u));
    (async () => {
      add(
        await listen<{ recording_id: string; target_name: string | null }>(
          "ov://open-review",
          (e) => {
            setTargetName(e.payload.target_name);
            openDetail(e.payload.recording_id);
          },
        ),
      );
      add(
        await listen<string>("ov://open-view", (e) => {
          setView(e.payload === "settings" ? "settings" : "history");
          refresh();
        }),
      );
      add(await listen("ov://history-changed", () => refresh()));
      add(await listen<string>("ov://notice", (e) => flash(e.payload)));
    })();
    return () => {
      cancelled = true;
      un.forEach((u) => u());
    };
  }, [refresh, openDetail, flash]);

  useEffect(() => {
    const t = window.setTimeout(() => refresh(search), 200);
    return () => window.clearTimeout(t);
  }, [search, refresh]);

  return (
    <div className="shell">
      <nav className="topbar">
        <span className="brand">OnlyVoice</span>
        <button
          className={view === "history" ? "tab active" : "tab"}
          onClick={() => {
            setView("history");
            refresh(search);
          }}
        >
          History
        </button>
        <button
          className={view === "settings" ? "tab active" : "tab"}
          onClick={() => setView("settings")}
        >
          Settings
        </button>
        <span className="assurance">audio never leaves this Mac</span>
      </nav>
      {notice && <div className="notice">{notice}</div>}
      {view === "history" && (
        <History rows={rows} search={search} setSearch={setSearch} open={openDetail} />
      )}
      {view === "review" && detail && (
        <Review
          detail={detail}
          targetName={targetName}
          back={() => {
            setView("history");
            refresh(search);
          }}
          flash={flash}
          reload={() => openDetail(detail.row.id)}
        />
      )}
      {view === "settings" && <SettingsView flash={flash} />}
    </div>
  );
}

// ── History (surface 03: an archive, not a feed) ───────────────────────────

function History({
  rows,
  search,
  setSearch,
  open,
}: {
  rows: Row[];
  search: string;
  setSearch: (s: string) => void;
  open: (id: string) => void;
}) {
  const totalH = rows.reduce((a, r) => a + r.duration_secs, 0) / 3600;
  return (
    <main className="content">
      <div className="history-head">
        <h1>History</h1>
        <span className="dim">
          {rows.length} recording{rows.length === 1 ? "" : "s"} · {totalH.toFixed(1)} h
        </span>
        <input
          className="search"
          placeholder="Search titles and transcripts"
          value={search}
          onChange={(e) => setSearch(e.target.value)}
        />
      </div>
      {rows.length === 0 && (
        <p className="empty">
          Nothing yet. Hold <kbd>⌥Space</kbd> and speak.
        </p>
      )}
      <ul className="rows">
        {rows.map((r) => (
          <li key={r.id}>
            <button className="row" onClick={() => open(r.id)}>
              <div className="row-main">
                <span className="row-title">
                  {r.title || "Untitled recording"}
                  {r.status === "failed" && <em className="badge badge-warn">needs attention</em>}
                  {r.status === "transcribing" && <em className="badge">transcribing…</em>}
                  {r.status === "recording" && <em className="badge badge-live">recording now</em>}
                </span>
                {r.first_line && <span className="row-first">{r.first_line}</span>}
              </div>
              <div className="row-meta">
                <span>{fmtDate(r.started_at_ms)}</span>
                <span>{fmtDur(r.duration_secs)}</span>
                <span className="dim2">
                  {r.audio_deleted ? "audio expired" : "audio on disk"}
                </span>
              </div>
            </button>
          </li>
        ))}
      </ul>
    </main>
  );
}

// ── Review (surface 02) ────────────────────────────────────────────────────

function Review({
  detail,
  targetName,
  back,
  flash,
  reload,
}: {
  detail: Detail;
  targetName: string | null;
  back: () => void;
  flash: (m: string) => void;
  reload: () => void;
}) {
  const r = detail.row;
  const [text, setText] = useState(detail.transcript ?? "");
  useEffect(() => setText(detail.transcript ?? ""), [detail]);
  // Persist edits (VERIFY §4: edits survive relaunch). Debounced autosave.
  useEffect(() => {
    if (detail.transcript_id === null || text === (detail.transcript ?? "")) return;
    const t = window.setTimeout(() => {
      invoke("ui_save_transcript_edit", {
        transcriptId: detail.transcript_id,
        text,
      }).catch(() => {});
    }, 600);
    return () => window.clearTimeout(t);
  }, [text, detail]);

  const insert = async () => {
    await invoke("ui_review_insert", { text }).catch((e) => flash(String(e)));
  };
  const copy = async () => {
    await invoke("ui_copy", { text });
    flash("Copied");
  };
  const retranscribe = async () => {
    await invoke("ui_retranscribe", { id: r.id }).catch((e) => flash(String(e)));
    flash("Re-transcribing…");
  };
  const del = async () => {
    if (!window.confirm("Delete this recording and its audio? This is local and permanent.")) return;
    await invoke("ui_delete_recording", { id: r.id }).catch((e) => flash(String(e)));
    back();
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey && e.key === "Enter") insert();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  return (
    <main className="content">
      <button className="back" onClick={back}>
        ← History
      </button>
      <div className="review-head">
        <h1>{r.title || "Untitled recording"}</h1>
        <span className="dim">
          {fmtDate(r.started_at_ms)} · {fmtDur(r.duration_secs)} ·{" "}
          {r.audio_deleted ? "audio expired" : "audio on disk · never uploaded"}
        </span>
      </div>
      {r.status === "failed" && (
        <div className="warnbar">
          This transcript may be incomplete (the recording ended early or a chunk
          couldn't be read). The audio file is intact.
        </div>
      )}
      <div className="pane">
        <div className="pane-head">
          <span>Transcript</span>
          <span className="dim2">
            {r.engine ?? "—"} · local · editable · <kbd>⌘↵</kbd> to insert
          </span>
        </div>
        {detail.transcript === null ? (
          <p className="empty">No transcript yet — try Re-transcribe.</p>
        ) : (
          <textarea value={text} onChange={(e) => setText(e.target.value)} rows={14} />
        )}
      </div>
      <div className="actions">
        <button className="primary" onClick={insert}>
          Insert{targetName ? ` into ${targetName}` : ""}
        </button>
        <button onClick={copy}>Copy</button>
        <button onClick={retranscribe}>Re-transcribe</button>
        <button className="danger" onClick={del}>
          Delete…
        </button>
        <span className="dim2 grow-right" title="Polish, Summary, Email Draft arrive with the polish phase">
          Actions ▾ (coming with the polish layer)
        </span>
      </div>
      <button className="linklike" onClick={reload}>
        refresh
      </button>
    </main>
  );
}

// ── Settings (surface 04) ──────────────────────────────────────────────────

function SettingsView({ flash }: { flash: (m: string) => void }) {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [dict, setDict] = useState<string[]>([]);
  const [phrase, setPhrase] = useState("");

  const load = useCallback(async () => {
    setSettings(await invoke<Settings>("ui_get_settings").catch(() => null));
    setDict(await invoke<string[]>("ui_dictionary").catch(() => []));
  }, []);
  useEffect(() => {
    load();
  }, [load]);

  const set = async (key: string, value: string) => {
    await invoke("ui_set_setting", { key, value }).catch((e) => flash(String(e)));
    load();
  };
  const addPhrase = async () => {
    if (!phrase.trim()) return;
    await invoke("ui_dictionary_add", { phrase }).catch((e) => flash(String(e)));
    setPhrase("");
    load();
  };

  if (!settings) return <main className="content" />;
  return (
    <main className="content settings">
      <h1>Settings</h1>

      <section>
        <h2>Hotkey</h2>
        <p>
          Hold <kbd>{settings.hotkey}</kbd> to dictate; tap to toggle for long
          memos. Remapping arrives with a later phase.
        </p>
      </section>

      <section>
        <h2>Insert vs. review</h2>
        <p className="dim">Recordings longer than this open the review window instead of inserting.</p>
        <div className="choices">
          {["15", "30", "45", "90", "0"].map((v) => (
            <button
              key={v}
              className={settings.insert_threshold_secs === v ? "choice active" : "choice"}
              onClick={() => set("insert_threshold_secs", v)}
            >
              {v === "0" ? "always review" : `${v}s`}
            </button>
          ))}
        </div>
      </section>

      <section>
        <h2>Retention</h2>
        <p className="dim">
          Transcripts are kept forever. Audio is deleted after — deletion is
          local and permanent; nothing was ever copied elsewhere.
        </p>
        <div className="choices">
          {[
            ["7", "7d"],
            ["30", "30d"],
            ["90", "90d"],
            ["365", "1y"],
            ["0", "∞"],
          ].map(([v, label]) => (
            <button
              key={v}
              className={settings.audio_retention_days === v ? "choice active" : "choice"}
              onClick={() => set("audio_retention_days", v)}
            >
              {label}
            </button>
          ))}
        </div>
      </section>

      <section>
        <h2>Models</h2>
        <p className="dim">Transcription runs on this Mac. Changes apply on next launch.</p>
        <div className="choices">
          {[
            ["parakeet-tdt-0.6b-v3-int8", "Parakeet v3 (fast)"],
            ["whisper-large-v3-turbo-q5", "Whisper turbo (robust)"],
          ].map(([v, label]) => (
            <button
              key={v}
              className={settings.asr_engine === v ? "choice active" : "choice"}
              onClick={() => set("asr_engine", v)}
            >
              {label}
            </button>
          ))}
        </div>
      </section>

      <section>
        <h2>Dictionary</h2>
        <p className="dim">
          Names and jargon that must come out spelled right ({dict.length}{" "}
          entr{dict.length === 1 ? "y" : "ies"}).
        </p>
        <div className="dict-add">
          <input
            value={phrase}
            placeholder="Add a word or name"
            onChange={(e) => setPhrase(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && addPhrase()}
          />
          <button onClick={addPhrase}>+ add</button>
        </div>
        <div className="dict">
          {dict.map((d) => (
            <span key={d} className="chip">
              {d}
              <button
                aria-label={`remove ${d}`}
                onClick={async () => {
                  await invoke("ui_dictionary_remove", { phrase: d });
                  load();
                }}
              >
                ×
              </button>
            </span>
          ))}
        </div>
      </section>

      <section>
        <h2>Network — default deny</h2>
        <table className="net">
          <thead>
            <tr>
              <th>Host</th>
              <th>Purpose</th>
              <th>Payload</th>
            </tr>
          </thead>
          <tbody>
            <tr>
              <td>huggingface.co</td>
              <td>model downloads (explicit, checksummed)</td>
              <td>nothing sent</td>
            </tr>
          </tbody>
        </table>
        <p className="dim">
          Audio files are never sent anywhere. This app makes no other network
          calls.
        </p>
      </section>
    </main>
  );
}
