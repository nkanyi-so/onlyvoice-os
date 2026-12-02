// The main window: a header, the list of takes, and one sheet. Settings
// replaces the two columns when open.
import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, type Settings, type Take, type TakeDetail } from "../lib/api";
import { Mark } from "../ui/Mark";
import { Sidebar } from "./Sidebar";
import { Sheet } from "./Sheet";
import { SettingsView } from "./Settings";
import "../styles/tokens.css";
import "../styles/window.css";

type View = "words" | "settings";

function TrustIndicator({ sent }: { sent: boolean }) {
  if (sent) {
    return (
      <span className="trust trust-sent">
        <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
          <path
            d="M2 7 h9 M8 4 l3 3 l-3 3"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.5"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
        </svg>
        This rewrite sent text to Claude. Audio stayed here.
      </span>
    );
  }
  return (
    <span className="trust trust-local">
      <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
        <rect
          x="2.5"
          y="6"
          width="9"
          height="6.5"
          rx="1.5"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.5"
        />
        <path
          d="M4.5 6 V4.2 a2.5 2.5 0 0 1 5 0 V6"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.5"
        />
      </svg>
      Everything on this Mac
    </span>
  );
}

export default function App() {
  // index.html#settings opens straight on settings.
  const [view, setView] = useState<View>(() =>
    window.location.hash === "#settings" ? "settings" : "words",
  );
  const [takes, setTakes] = useState<Take[]>([]);
  const [search, setSearch] = useState<string>("");
  const [showDiscarded, setShowDiscarded] = useState<boolean>(false);
  const [detail, setDetail] = useState<TakeDetail | null>(null);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [targetName, setTargetName] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const toastTimer = useRef<number | undefined>(undefined);

  const say = useCallback((message: string) => {
    setToast(message);
    window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), 4000);
  }, []);

  // Event listeners are registered once, so what they read goes through refs.
  const searchRef = useRef<string>("");
  const discardedRef = useRef<boolean>(false);
  const openIdRef = useRef<string | null>(null);
  // Set when the user picks a take or one arrives for reading; cleared when
  // the list should fall back to "the latest take".
  const pinnedRef = useRef<boolean>(false);

  const loadSettings = useCallback(async () => {
    // Never checks the Keychain: this runs at launch, in a hidden window.
    setSettings(await api.settings(false).catch(() => null));
  }, []);

  const open = useCallback(async (id: string | null) => {
    openIdRef.current = id;
    if (id === null) {
      setDetail(null);
      return;
    }
    const d = await api.take(id).catch(() => null);
    // A slower answer for a take the user has already left is dropped.
    if (openIdRef.current === id) setDetail(d);
  }, []);

  const refresh = useCallback(async () => {
    const list = await api
      .takes(searchRef.current, discardedRef.current)
      .catch(() => []);
    setTakes(list);
    const current = openIdRef.current;
    const stillThere = current !== null && list.some((t) => t.id === current);
    if (discardedRef.current) {
      if (!stillThere) open(null);
      return;
    }
    // The window opens on the latest take, and follows new ones until the
    // user picks a take themselves.
    if (!stillThere || !pinnedRef.current) {
      const latest = list[0]?.id ?? null;
      if (latest !== current) {
        open(latest);
        return;
      }
    }
    if (current !== null) open(current);
  }, [open]);

  useEffect(() => {
    loadSettings();
    refresh();
    let cancelled = false;
    const off: Array<() => void> = [];
    const keep = (u: () => void) => (cancelled ? u() : off.push(u));
    (async () => {
      keep(
        await listen<{ recording_id: string; target_name: string | null }>(
          "ov://open-review",
          (e) => {
            setTargetName(e.payload.target_name);
            setView("words");
            pinnedRef.current = true;
            open(e.payload.recording_id);
          },
        ),
      );
      keep(
        await listen<string>("ov://open-view", (e) => {
          setView(e.payload === "settings" ? "settings" : "words");
          refresh();
        }),
      );
      keep(await listen("ov://history-changed", () => refresh()));
      keep(await listen<string>("ov://notice", (e) => say(e.payload)));
    })();
    return () => {
      cancelled = true;
      off.forEach((u) => u());
    };
  }, [loadSettings, refresh, open, say]);

  useEffect(() => {
    searchRef.current = search;
    discardedRef.current = showDiscarded;
    const t = window.setTimeout(refresh, 150);
    return () => window.clearTimeout(t);
  }, [search, showDiscarded, refresh]);

  const pick = (id: string) => {
    pinnedRef.current = true;
    open(id);
  };

  const sent =
    view === "words" && detail !== null && detail.rewrite_id !== null;

  return (
    <div className="window">
      <header className="topbar">
        <Mark />
        <span className="wordmark">OnlyVoice</span>
        <span className="spacer" />
        {view === "words" && <TrustIndicator sent={sent} />}
        {view === "words" ? (
          <button className="toplink" onClick={() => setView("settings")}>
            Settings
          </button>
        ) : (
          <button
            className="toplink"
            onClick={() => {
              setView("words");
              loadSettings();
            }}
          >
            Back to your words
          </button>
        )}
      </header>
      {view === "settings" ? (
        <SettingsView say={say} onChange={loadSettings} />
      ) : (
        <div className="columns">
          <Sidebar
            takes={takes}
            openId={detail?.row.id ?? null}
            search={search}
            onSearch={setSearch}
            showDiscarded={showDiscarded}
            onShowDiscarded={(on) => {
              pinnedRef.current = false;
              setShowDiscarded(on);
            }}
            onPick={pick}
          />
          <Sheet
            key={detail?.row.id ?? "none"}
            detail={detail}
            settings={settings}
            targetName={targetName}
            hasTakes={takes.length > 0}
            searching={search.trim() !== ""}
            say={say}
            reload={() =>
              openIdRef.current ? open(openIdRef.current) : Promise.resolve()
            }
            onRemoved={() => {
              pinnedRef.current = false;
              refresh();
            }}
            openSettings={() => setView("settings")}
          />
        </div>
      )}
      {toast && (
        <div className="toast" role="status">
          {toast}
        </div>
      )}
    </div>
  );
}
