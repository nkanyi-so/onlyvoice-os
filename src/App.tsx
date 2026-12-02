// Main window: History (design surface 03), Review (02), Settings (04).
// Every surface states the same fact once, quietly: the recording is already
// on disk, and the audio stays on this Mac.
import { useCallback, useEffect, useId, useRef, useState } from "react";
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
  discarded: boolean;
  discard_expires_at_ms: number | null;
};

type Detail = {
  row: Row;
  transcript_id: string | null;
  transcript: string | null;
  segments_json: string | null;
  session_dir: string;
  polish_id: string | null;
  polish: string | null;
  polish_model: string | null;
  polish_latency_ms: number | null;
  polish_issues: string | null;
  rewrite_id: string | null;
  rewrite: string | null;
  rewrite_model: string | null;
  rewrite_issues: string | null;
};

type Settings = {
  insert_threshold_secs: string;
  audio_retention_days: string;
  asr_engine: string;
  polish_enabled: string;
  polish_keepalive_min: string;
  polish_model: string;
  polish_model_running: string;
  ollama_available: boolean;
  rewrite_model: string;
  rewrite_available: boolean;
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
  const [showDiscarded, setShowDiscarded] = useState<boolean>(false);
  const [detail, setDetail] = useState<Detail | null>(null);
  const [targetName, setTargetName] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const noticeTimer = useRef<number | undefined>(undefined);

  const flash = useCallback((msg: string) => {
    setNotice(msg);
    window.clearTimeout(noticeTimer.current);
    noticeTimer.current = window.setTimeout(() => setNotice(null), 4000);
  }, []);

  // Read through a ref so event-driven refreshes keep the current view.
  const showDiscardedRef = useRef<boolean>(false);
  const refresh = useCallback(async (q?: string) => {
    const r = await invoke<Row[]>("ui_list_recordings", {
      search: q ?? null,
      limit: 200,
      discarded: showDiscardedRef.current,
    }).catch(() => []);
    setRows(r);
  }, []);

  const recover = useCallback(
    async (id: string) => {
      await invoke("ui_recover_discarded", { id }).catch((e) => flash(String(e)));
      refresh();
    },
    [flash, refresh],
  );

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
    if (showDiscardedRef.current !== showDiscarded) {
      // Never render one view's rows under the other view's layout.
      showDiscardedRef.current = showDiscarded;
      setRows([]);
    }
    const t = window.setTimeout(() => refresh(search), 200);
    return () => window.clearTimeout(t);
  }, [search, showDiscarded, refresh]);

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
        <History
          rows={rows}
          search={search}
          setSearch={setSearch}
          open={openDetail}
          showDiscarded={showDiscarded}
          setShowDiscarded={setShowDiscarded}
          recover={recover}
        />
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
  showDiscarded,
  setShowDiscarded,
  recover,
}: {
  rows: Row[];
  search: string;
  setSearch: (s: string) => void;
  open: (id: string) => void;
  showDiscarded: boolean;
  setShowDiscarded: (v: boolean) => void;
  recover: (id: string) => void;
}) {
  const totalH = rows.reduce((a, r) => a + r.duration_secs, 0) / 3600;
  const hoursLeft = (r: Row): number =>
    Math.max(0, Math.ceil(((r.discard_expires_at_ms ?? 0) - Date.now()) / 3_600_000));
  return (
    <main className="content">
      <div className="history-head">
        <h1>History</h1>
        <span className="dim">
          {rows.length} recording{rows.length === 1 ? "" : "s"} · {totalH.toFixed(1)} h
        </span>
        <button
          className={showDiscarded ? "choice active" : "choice"}
          aria-pressed={showDiscarded}
          onClick={() => setShowDiscarded(!showDiscarded)}
          title="Takes thrown away while recording"
        >
          Discarded
        </button>
        <input
          className="search"
          aria-label="Search titles and transcripts"
          placeholder="Search titles and transcripts"
          value={search}
          onChange={(e) => setSearch(e.target.value)}
        />
      </div>
      {showDiscarded && (
        <p className="dim">
          Takes you threw away with <kbd>esc</kbd> or <kbd>⌥⌫</kbd>. The audio is kept for a
          day in case it was a slip, then deleted for good.
        </p>
      )}
      {rows.length === 0 && (
        <p className="empty">
          {showDiscarded ? (
            "No discarded takes."
          ) : (
            <>
              Nothing yet. Hold <kbd>⌥Space</kbd> and speak.
            </>
          )}
        </p>
      )}
      <ul className="rows">
        {showDiscarded &&
          rows.map((r) => (
            <li key={r.id}>
              <div className="row row-discarded">
                <div className="row-main">
                  <span className="row-title">Discarded take</span>
                  <span className="row-first">
                    {fmtDate(r.started_at_ms)} · {fmtDur(r.duration_secs)} · deleted in{" "}
                    {hoursLeft(r)} h
                  </span>
                </div>
                <button className="choice" onClick={() => recover(r.id)}>
                  Recover and transcribe
                </button>
              </div>
            </li>
          ))}
        {!showDiscarded && rows.map((r) => (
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
  // A polish the gate held back must NEVER be the default text — that is how
  // an executed request ended up looking like the answer. Raw wins; the
  // rejected polish is available below, clearly labelled.
  const polishHeld = !!detail.polish_issues;
  const hasPolish = detail.polish !== null && !polishHeld;
  const primary = hasPolish ? detail.polish ?? "" : detail.transcript ?? "";
  const [text, setText] = useState(primary);
  useEffect(() => {
    setText(hasPolish ? detail.polish ?? "" : detail.transcript ?? "");
    setPolishing(false); // a swapped-in recording starts with a clean chip
  }, [detail]); // eslint-disable-line react-hooks/exhaustive-deps

  // Background polish lands via history-changed / ov://polish. The listeners
  // are registered once, so EVERYTHING they touch goes through refs — a
  // captured `reload` or id would be stale after navigating to a newer
  // recording (the "shows the previous session's polish" bug).
  const [polishing, setPolishing] = useState(false);
  const reloadRef = useRef(reload);
  const textRef = useRef(text);
  const primaryRef = useRef(primary);
  const idRef = useRef(r.id);
  useEffect(() => {
    reloadRef.current = reload;
    textRef.current = text;
    primaryRef.current = primary;
    idRef.current = r.id;
  });
  useEffect(() => {
    let cancelled = false;
    const uns: Array<() => void> = [];
    (async () => {
      const u1 = await listen("ov://history-changed", () => {
        // Only reload while the user hasn't started editing.
        if (textRef.current === primaryRef.current) reloadRef.current();
      });
      const u2 = await listen<{ recording_id: string; state: string }>(
        "ov://polish",
        (e) => {
          if (e.payload.recording_id !== idRef.current) return;
          setPolishing(e.payload.state === "start");
          if (e.payload.state === "done" && textRef.current === primaryRef.current) {
            reloadRef.current();
          }
        },
      );
      if (cancelled) {
        u1();
        u2();
      } else {
        uns.push(u1, u2);
      }
    })();
    return () => {
      cancelled = true;
      uns.forEach((u) => u());
    };
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  // Persist edits (VERIFY §4): polished edits to the polish row, raw edits
  // to the transcript row. Debounced autosave.
  useEffect(() => {
    if (text === primary) return;
    const t = window.setTimeout(() => {
      if (hasPolish && detail.polish_id) {
        invoke("ui_save_polish_edit", { polishId: detail.polish_id, text }).catch(() => {});
      } else if (detail.transcript_id) {
        invoke("ui_save_transcript_edit", {
          transcriptId: detail.transcript_id,
          text,
        }).catch(() => {});
      }
    }, 600);
    return () => window.clearTimeout(t);
  }, [text]); // eslint-disable-line react-hooks/exhaustive-deps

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
  const repolish = async () => {
    await invoke("ui_repolish", { id: r.id }).catch((e) => flash(String(e)));
    flash("Re-polishing…");
  };
  const del = async () => {
    if (!window.confirm("Delete this recording and its audio? This is local and permanent.")) return;
    await invoke("ui_delete_recording", { id: r.id }).catch((e) => flash(String(e)));
    back();
  };
  const rewrite = async () => {
    await invoke("ui_rewrite", { id: r.id })
      .then(() => flash("Rewriting… (text of this take is sent to Claude)"))
      .catch((e) => flash(String(e)));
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
      {polishHeld && (
        <div className="warnbar">
          The polish was held back ({detail.polish_issues}). You're seeing{" "}
          <strong>your own words</strong> — the transcript, exactly as spoken.
          The rejected polish is at the bottom if you want to look.
        </div>
      )}
      <div className="pane">
        <div className="pane-head">
          <span>
            {hasPolish ? "Polished" : polishHeld ? "Transcript (polish rejected)" : "Transcript"}
            {polishing && <em className="chip-polishing">polishing…</em>}
          </span>
          <span className="dim2">
            {hasPolish
              ? `polished by ${detail.polish_model}${
                  detail.polish_latency_ms ? ` · ${(detail.polish_latency_ms / 1000).toFixed(1)}s` : ""
                } · editable`
              : `${r.engine ?? "—"} · local · editable`}{" "}
            · <kbd>⌘↵</kbd> to insert
          </span>
        </div>
        {detail.transcript === null ? (
          <p className="empty">No transcript yet — try Re-transcribe.</p>
        ) : (
          <textarea value={text} onChange={(e) => setText(e.target.value)} rows={12} />
        )}
      </div>
      {hasPolish && (
        <details className="rawpane">
          <summary>
            Raw transcript <span className="dim2">{r.engine ?? ""} · local</span>
          </summary>
          <p>{detail.transcript}</p>
        </details>
      )}
      {polishHeld && detail.polish && (
        <details className="rawpane held">
          <summary>
            Rejected polish{" "}
            <span className="dim2">not used — {detail.polish_issues}</span>
          </summary>
          <p>{detail.polish}</p>
        </details>
      )}
      <div className="actions">
        <button className="primary" onClick={insert}>
          Insert{targetName ? ` into ${targetName}` : ""}
        </button>
        <button onClick={copy}>Copy</button>
        <button onClick={retranscribe}>Re-transcribe</button>
        <button onClick={repolish} disabled={detail.transcript === null}>
          Re-polish
        </button>
        <button onClick={rewrite} disabled={detail.transcript === null}>
          Rewrite
        </button>
        <button className="danger" onClick={del}>
          Delete…
        </button>
      </div>
      {detail.rewrite !== null && (
        <details className="rejected" open={!detail.rewrite_issues}>
          <summary>
            {detail.rewrite_issues ? "Rewrite set aside" : "Rewrite"}{" "}
            <span className="dim2">
              {detail.rewrite_issues
                ? `stayed at Clean — ${detail.rewrite_issues}`
                : `by ${detail.rewrite_model}. This rewrite sent text to Claude. Audio stayed here.`}
            </span>
          </summary>
          <p>{detail.rewrite}</p>
          <button
            className="linklike"
            onClick={async () => {
              await invoke("ui_copy", { text: detail.rewrite });
              flash("Copied");
            }}
          >
            copy
          </button>
        </details>
      )}
      <button className="linklike" onClick={reload}>
        refresh
      </button>
    </main>
  );
}

// ── Settings (surface 04) ──────────────────────────────────────────────────

type CorrectionRow = {
  id: string;
  heard: string;
  meant: string;
  hits: number;
  status: string;
  auto_applicable: boolean;
};

function RewriteKeyField({
  hasKey,
  flash,
  onChange,
}: {
  hasKey: boolean;
  flash: (m: string) => void;
  onChange: () => void;
}) {
  const [key, setKey] = useState<string>("");
  return (
    <form
      className="model-field"
      onSubmit={async (e) => {
        e.preventDefault();
        if (!key.trim()) return;
        await invoke("ui_rewrite_key_set", { key })
          .then(() => flash("Key saved in your Keychain"))
          .catch((err) => flash(String(err)));
        setKey("");
        onChange();
      }}
    >
      <label htmlFor="rewrite-key" className="dim">
        Anthropic API key (kept in your Keychain, never shown again)
      </label>
      <div className="dict-add model-field-row">
        <input
          id="rewrite-key"
          type="password"
          value={key}
          placeholder={hasKey ? "A key is saved" : "Paste a key"}
          onChange={(e) => setKey(e.target.value)}
          spellCheck={false}
          autoComplete="off"
        />
        <button type="submit" disabled={!key.trim()}>
          Save
        </button>
        {hasKey && (
          <button
            type="button"
            onClick={async () => {
              await invoke("ui_rewrite_key_clear").catch((err) => flash(String(err)));
              onChange();
            }}
          >
            Remove
          </button>
        )}
      </div>
    </form>
  );
}

function PolishModelField({
  current,
  onSave,
  label = "Model (any local Ollama model; applies on next launch)",
}: {
  current: string;
  onSave: (model: string) => void;
  label?: string;
}) {
  const fieldId = useId();
  const [model, setModel] = useState<string>(current);
  useEffect(() => setModel(current), [current]);
  const dirty = model.trim() !== "" && model.trim() !== current;
  return (
    <form
      className="model-field"
      onSubmit={(e) => {
        e.preventDefault();
        if (dirty) onSave(model.trim());
      }}
    >
      <label htmlFor={fieldId} className="dim">
        {label}
      </label>
      <div className="dict-add model-field-row">
        <input
          id={fieldId}
          value={model}
          onChange={(e) => setModel(e.target.value)}
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
        />
        <button type="submit" disabled={!dirty}>
          Save
        </button>
      </div>
    </form>
  );
}

function SettingsView({ flash }: { flash: (m: string) => void }) {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [dict, setDict] = useState<string[]>([]);
  const [phrase, setPhrase] = useState("");
  const [corrections, setCorrections] = useState<CorrectionRow[]>([]);

  const load = useCallback(async () => {
    setSettings(await invoke<Settings>("ui_get_settings").catch(() => null));
    setDict(await invoke<string[]>("ui_dictionary").catch(() => []));
    setCorrections(await invoke<CorrectionRow[]>("ui_corrections").catch(() => []));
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
          memos. Add <kbd>⇧</kbd> to make that one take a Rewrite.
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
        <p className="dim">
          Transcription runs on this Mac. Changes apply on next launch. Whisper
          won the measured comparison on your own recordings — more accurate on
          names and product codes, faster on long memos, and the only engine
          that can use your dictionary.
        </p>
        <div className="choices">
          {[
            ["whisper-large-v3-turbo-q5", "Whisper turbo (recommended)"],
            ["parakeet-tdt-0.6b-v3-int8", "Parakeet v3"],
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
        <h2>Polish</h2>
        <p className="dim">
          A small local model (Ollama, on this Mac) turns raw transcripts into
          clean prose. Idle residency costs memory only — no CPU, no heat.{" "}
          {settings.ollama_available
            ? `Running · ${settings.polish_model_running}`
            : "Ollama is not running — transcripts ship raw"}
        </p>
        <div className="choices">
          {[
            ["true", "on"],
            ["false", "off"],
          ].map(([v, label]) => (
            <button
              key={v}
              className={settings.polish_enabled === v ? "choice active" : "choice"}
              onClick={() => set("polish_enabled", v)}
            >
              {label}
            </button>
          ))}
        </div>
        <PolishModelField current={settings.polish_model} onSave={(v) => set("polish_model", v)} />
        <p className="dim" style={{ marginTop: 10 }}>
          Keep the model in memory after use (longer = instant polish all day,
          ~3 GB memory while resident; shorter = memory back sooner, cold
          reload after a break):
        </p>
        <div className="choices">
          {[
            ["5", "5 min"],
            ["30", "30 min"],
            ["60", "1 h"],
          ].map(([v, label]) => (
            <button
              key={v}
              className={settings.polish_keepalive_min === v ? "choice active" : "choice"}
              onClick={() => set("polish_keepalive_min", v)}
            >
              {label}
            </button>
          ))}
        </div>
      </section>

      <section>
        <h2>Rewrite</h2>
        <p className="dim">
          Rewrite sends the text of one take to Claude (api.anthropic.com) when
          you ask for it. Audio never leaves this Mac.{" "}
          {settings.rewrite_available
            ? "A key is saved in your Keychain."
            : "No API key saved: Rewrite is unavailable and Clean is used."}
        </p>
        <RewriteKeyField hasKey={settings.rewrite_available} flash={flash} onChange={load} />
        <PolishModelField
          label="Rewrite model"
          current={settings.rewrite_model}
          onSave={(v) => set("rewrite_model", v)}
        />
      </section>

      <section>
        <h2>Learned vocabulary</h2>
        <p className="dim">
          Words the app got wrong and you corrected. "Apply" lets a correction
          fix future transcripts automatically. Entries marked{" "}
          <em className="badge">hint only</em> are too ambiguous to rewrite
          safely — a rule like "Cody → Codie" would corrupt every legitimate
          "Cody" — so those are only added to the dictionary, which improves
          recognition without ever replacing a word.
        </p>
        <div className="dict-add">
          <button
            onClick={async () => {
              const [rules, terms] = await invoke<[number, number]>(
                "ui_learn_from_history",
              ).catch(() => [0, 0] as [number, number]);
              flash(`Learned ${rules} correction(s) and ${terms} term(s) from your edits`);
              load();
            }}
          >
            Import from my past edits
          </button>
        </div>
        {corrections.length === 0 && (
          <p className="dim2">
            Nothing learned yet — corrections you make in the review window
            show up here.
          </p>
        )}
        {corrections.length > 0 && (
          <table className="net corrections">
            <thead>
              <tr>
                <th>Heard</th>
                <th>Should be</th>
                <th>Times</th>
                <th></th>
              </tr>
            </thead>
            <tbody>
              {corrections.map((c) => (
                <tr key={c.id}>
                  <td className="dim">{c.heard}</td>
                  <td>
                    {c.meant}
                    {!c.auto_applicable && (
                      <em className="badge">
                        hint only
                      </em>
                    )}
                  </td>
                  <td>{c.hits}×</td>
                  <td className="right">
                    {c.status === "approved" ? (
                      <>
                        <span className="dim2">
                          {c.auto_applicable ? "applied" : "in dictionary"}
                        </span>
                        <button
                          className="mini"
                          title="Stop using this correction"
                          onClick={async () => {
                            await invoke("ui_set_correction", { id: c.id, status: "rejected" });
                            load();
                          }}
                        >
                          Undo
                        </button>
                      </>
                    ) : (
                      <>
                        <button
                          className="mini"
                          onClick={async () => {
                            await invoke("ui_set_correction", { id: c.id, status: "approved" });
                            load();
                          }}
                        >
                          {c.auto_applicable ? "Apply" : "Add to dictionary"}
                        </button>
                        <button
                          className="mini"
                          onClick={async () => {
                            await invoke("ui_set_correction", { id: c.id, status: "rejected" });
                            load();
                          }}
                        >
                          Ignore
                        </button>
                      </>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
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
              <td>127.0.0.1 (Ollama)</td>
              <td>polish — local model on this Mac</td>
              <td>transcript text, loopback only</td>
            </tr>
            <tr>
              <td>api.anthropic.com</td>
              <td>Rewrite — only for a take you choose to rewrite</td>
              <td>transcript text of that take, never audio</td>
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
