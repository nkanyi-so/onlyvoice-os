// One take on one sheet: title, the three-level dial, a one-line note for
// the level, the words (editable), Insert and Copy.
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { listen } from "@tauri-apps/api/event";
import {
  api,
  type LevelName,
  type Settings,
  type TakeDetail,
  type WordFix,
} from "../lib/api";
import {
  audioNote,
  changeNote,
  dayLabel,
  setAsideReason,
  spokenLength,
  timeOfDay,
} from "../lib/format";
import { Dial } from "../ui/Dial";

/** Which stored text is on the sheet. */
type Source = "spoken" | "clean" | "rewrite";

const LEVEL_NOTES: Record<LevelName, string> = {
  as_spoken: "Exactly what you said, untouched.",
  clean: "Fillers and false starts removed. Your sentences, in your order.",
  rewrite: "Restructured and tightened by a stronger model. Nothing added.",
};

const LEVELS: Array<{ value: LevelName; label: string }> = [
  { value: "as_spoken", label: "As spoken" },
  { value: "clean", label: "Clean" },
  { value: "rewrite", label: "Rewrite" },
];

function startingLevel(d: TakeDetail): LevelName {
  if (d.rewrite !== null && !d.rewrite_issues) return "rewrite";
  if (d.polish !== null && !d.polish_issues) return "clean";
  // A take whose Clean is still on its way opens at Clean and fills in.
  return d.transcript === null || d.polish === null ? "clean" : "as_spoken";
}

/** The text a level really shows: a level that is missing or was set aside
 *  falls back one step, unless the owner asked to see it anyway. */
function sourceFor(d: TakeDetail, level: LevelName, force: boolean): Source {
  if (level === "rewrite") {
    if (d.rewrite !== null && (!d.rewrite_issues || force)) return "rewrite";
    return sourceFor(d, "clean", false);
  }
  if (level === "clean") {
    if (d.polish !== null && (!d.polish_issues || force)) return "clean";
  }
  return "spoken";
}

function textOf(d: TakeDetail, source: Source): string {
  if (source === "rewrite") return d.rewrite ?? "";
  if (source === "clean") return d.polish ?? "";
  return d.transcript ?? "";
}

export function Sheet({
  detail,
  settings,
  targetName,
  hasTakes,
  searching,
  say,
  reload,
  onRemoved,
  openSettings,
}: {
  detail: TakeDetail | null;
  settings: Settings | null;
  targetName: string | null;
  hasTakes: boolean;
  searching: boolean;
  say: (message: string) => void;
  reload: () => Promise<void>;
  onRemoved: () => void;
  openSettings: () => void;
}) {
  if (detail === null) {
    return (
      <main className="sheet">
        <p className="sheet-blank">
          {hasTakes || searching ? (
            "Pick a take on the left."
          ) : (
            <>
              Hold <kbd>⌥ Space</kbd> and talk. Your words land where your
              cursor is, and every take shows up here.
            </>
          )}
        </p>
      </main>
    );
  }
  return (
    <TakeSheet
      detail={detail}
      settings={settings}
      targetName={targetName}
      say={say}
      reload={reload}
      onRemoved={onRemoved}
      openSettings={openSettings}
    />
  );
}

function TakeSheet({
  detail,
  settings,
  targetName,
  say,
  reload,
  onRemoved,
  openSettings,
}: {
  detail: TakeDetail;
  settings: Settings | null;
  targetName: string | null;
  say: (message: string) => void;
  reload: () => Promise<void>;
  onRemoved: () => void;
  openSettings: () => void;
}) {
  const take = detail.row;
  const [level, setLevel] = useState<LevelName>(() => startingLevel(detail));
  const [force, setForce] = useState<boolean>(false);
  const [draft, setDraft] = useState<{ source: Source; text: string } | null>(
    null,
  );
  const [working, setWorking] = useState<"clean" | "rewrite" | null>(null);
  const [fixes, setFixes] = useState<WordFix[]>([]);
  const [menuOpen, setMenuOpen] = useState<boolean>(false);

  // While an edit is on the sheet it stays on the text being edited, even
  // if a Clean version arrives in the background meanwhile: text must never
  // be swapped under the caret. The dial is moved to match.
  const natural = sourceFor(detail, level, force);
  const source = draft?.source ?? natural;
  useEffect(() => {
    if (draft !== null && draft.source !== natural) {
      setLevel(draft.source === "spoken" ? "as_spoken" : draft.source);
    }
  }, [draft, natural]);

  const idOf = useCallback(
    (which: Source): string | null =>
      which === "rewrite"
        ? detail.rewrite_id
        : which === "clean"
          ? detail.polish_id
          : detail.transcript_id,
    [detail.rewrite_id, detail.polish_id, detail.transcript_id],
  );

  // ── saving edits ────────────────────────────────────────────────────────
  // What this sheet has saved, by row id. It outranks the loaded take, which
  // is not fetched again after each save; without it, leaving a level and
  // coming back would show (and then save over) the text from before.
  const [saved, setSaved] = useState<Record<string, string>>({});
  const sourceId = idOf(source);
  const stored =
    (sourceId !== null ? saved[sourceId] : undefined) ?? textOf(detail, source);
  const text = draft !== null ? draft.text : stored;
  const hasWords = detail.transcript !== null;

  const savedRef = useRef<Record<string, string>>({});
  // The text of each row as it was before the owner started changing it:
  // what a settled edit is compared with to learn word fixes.
  const beforeRef = useRef<Record<string, string>>({});
  const storedRef = useRef(stored);
  storedRef.current = stored;

  const save = useCallback(
    async (which: Source, value: string): Promise<void> => {
      const id = idOf(which);
      if (id === null) return;
      if ((savedRef.current[id] ?? textOf(detail, which)) === value) return;
      savedRef.current[id] = value;
      setSaved((all) => ({ ...all, [id]: value }));
      try {
        if (which === "spoken") await api.saveSpoken(id, value);
        else await api.savePolished(id, value);
      } catch (e) {
        say(`Couldn't save your edit: ${String(e)}`);
      }
    },
    [detail, idOf, say],
  );

  // Save a little after the last keystroke, and at once when the sheet goes
  // away or the level changes, so an edit is never dropped.
  const pendingRef = useRef<{ source: Source; text: string } | null>(null);
  const saveRef = useRef(save);
  useEffect(() => {
    saveRef.current = save;
  }, [save]);
  useEffect(() => {
    if (draft === null) return;
    pendingRef.current = draft;
    const t = window.setTimeout(() => {
      pendingRef.current = null;
      saveRef.current(draft.source, draft.text);
    }, 600);
    return () => window.clearTimeout(t);
  }, [draft]);
  const flush = useCallback((): Promise<void> => {
    const pending = pendingRef.current;
    pendingRef.current = null;
    return pending
      ? saveRef.current(pending.source, pending.text)
      : Promise.resolve();
  }, []);

  // An edit has settled (focus left the words, the level changed, the text
  // was inserted or copied, or the sheet closed): save it, then learn from
  // the whole change at once. Learning from each timed save would offer
  // fixes for half-typed words.
  const mountedRef = useRef(true);
  // Counts keystrokes, so an offer that comes back late is dropped if the
  // owner has started typing again.
  const typedRef = useRef(0);
  const settle = useCallback(async (): Promise<void> => {
    await flush();
    const typedAtStart = typedRef.current;
    const pairs = Object.entries(beforeRef.current);
    beforeRef.current = {};
    for (const [id, before] of pairs) {
      const after = savedRef.current[id];
      if (after === undefined || after === before) continue;
      const offered = await api.learnFromEdit(before, after).catch(() => []);
      // Replace, never keep: an older offer may be about a word since fixed.
      if (mountedRef.current && typedRef.current === typedAtStart)
        setFixes(offered);
    }
  }, [flush]);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      settle();
    };
  }, [settle]);

  const onType = (value: string) => {
    if (sourceId !== null && !(sourceId in beforeRef.current)) {
      beforeRef.current[sourceId] = storedRef.current;
    }
    typedRef.current += 1;
    setFixes([]);
    setDraft({ source, text: value });
  };

  const pickLevel = (next: LevelName) => {
    settle();
    setDraft(null);
    setForce(false);
    setLevel(next);
  };

  // ── background work on this take ────────────────────────────────────────
  const idRef = useRef(take.id);
  useEffect(() => {
    let cancelled = false;
    const off: Array<() => void> = [];
    const keep = (u: () => void) => (cancelled ? u() : off.push(u));
    const watch = (event: string, kind: "clean" | "rewrite") =>
      listen<{ recording_id: string; state: string }>(event, (e) => {
        if (e.payload.recording_id !== idRef.current) return;
        setWorking((w) =>
          e.payload.state === "start" ? kind : w === kind ? null : w,
        );
      });
    (async () => {
      keep(await watch("ov://polish", "clean"));
      keep(await watch("ov://rewrite", "rewrite"));
    })();
    return () => {
      cancelled = true;
      off.forEach((u) => u());
    };
  }, []);

  // ── actions ─────────────────────────────────────────────────────────────
  const insert = useCallback(async () => {
    if (text.trim() === "") return;
    await settle();
    await api.insert(text).catch((e) => say(String(e)));
  }, [text, settle, say]);
  const copy = async () => {
    settle();
    await api.copy(text);
    say("Copied");
  };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey && e.key === "Enter") {
        e.preventDefault();
        insert();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [insert]);

  // The More menu closes on Esc (focus goes back to its button) and on a
  // click or a focus move anywhere outside it.
  const moreRef = useRef<HTMLDivElement | null>(null);
  const moreButtonRef = useRef<HTMLButtonElement | null>(null);
  useEffect(() => {
    if (!menuOpen) return;
    const outside = (e: Event) => {
      if (e.target instanceof Node && !moreRef.current?.contains(e.target))
        setMenuOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      setMenuOpen(false);
      moreButtonRef.current?.focus();
    };
    document.addEventListener("mousedown", outside);
    document.addEventListener("focusin", outside);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", outside);
      document.removeEventListener("focusin", outside);
      document.removeEventListener("keydown", onKey);
    };
  }, [menuOpen]);

  const run = async (what: () => Promise<void>, started: string) => {
    setMenuOpen(false);
    try {
      // Save the edit, then let go of it: what comes back replaces the
      // text on the sheet, and must not be hidden behind the old edit.
      await settle();
      setDraft(null);
      await what();
      say(started);
    } catch (e) {
      say(String(e));
    }
  };
  const remove = async () => {
    setMenuOpen(false);
    if (
      !window.confirm("Delete this take and its audio? This can't be undone.")
    )
      return;
    await api.remove(take.id).catch((e) => say(String(e)));
    onRemoved();
  };

  // ── the words grow with their content ───────────────────────────────────
  const areaRef = useRef<HTMLTextAreaElement | null>(null);
  useLayoutEffect(() => {
    const el = areaRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.max(220, el.scrollHeight)}px`;
  }, [text, source]);

  const title =
    take.title?.trim() ||
    take.first_line?.trim() ||
    (hasWords ? "Nothing said" : "A new take");
  const meta = [
    `${dayLabel(take.started_at_ms)} ${timeOfDay(take.started_at_ms)}`,
    spokenLength(take.duration_secs),
    audioNote(take.audio_deleted, settings?.audio_retention_days ?? "90"),
  ].join(" · ");

  const fix = fixes[0] ?? null;
  const answerFix = async (always: boolean) => {
    if (fix === null) return;
    setFixes((list) => list.slice(1));
    if (!always) return;
    await api
      .setWordFix(fix.id, "approved")
      .then(() => say(`From now on “${fix.heard}” becomes “${fix.meant}”`))
      .catch((e) => say(String(e)));
  };

  return (
    <main className="sheet">
      <div className="sheet-inner">
        <div className="sheet-head">
          <h1>{title}</h1>
          <span className="sheet-meta">{meta}</span>
        </div>

        <div className="level">
          <Dial
            label="How much OnlyVoice changes your words"
            options={LEVELS}
            value={level}
            onPick={pickLevel}
          />
          <span className="level-note">{LEVEL_NOTES[level]}</span>
        </div>

        <Aside
          detail={detail}
          level={level}
          force={force}
          working={working}
          settings={settings}
          onForce={() => {
            settle();
            setDraft(null);
            setForce((f) => !f);
          }}
          onRewrite={() =>
            run(
              // Save first: the rewrite is made from the stored words.
              () => api.rewrite(take.id),
              "Rewriting. The text of this take is going to Claude.",
            )
          }
          onClean={() => run(() => api.cleanAgain(take.id), "Cleaning up…")}
          onRetry={() =>
            run(() => api.transcribeAgain(take.id), "Transcribing again…")
          }
          onBringBack={() =>
            run(() => api.bringBack(take.id).then(reload), "Brought back")
          }
          openSettings={openSettings}
        />

        {hasWords ? (
          <textarea
            ref={areaRef}
            className="words"
            aria-label="The words of this take"
            value={text}
            spellCheck
            onChange={(e) => onType(e.target.value)}
            onBlur={settle}
          />
        ) : (
          <p className="words words-empty">
            {take.status === "failed" ? "No words yet." : "Transcribing…"}
          </p>
        )}

        {fix !== null && (
          <div className="fix" role="status">
            <span>
              Always change <s>{fix.heard}</s> to <strong>{fix.meant}</strong>?
            </span>
            <button className="btn btn-solid" onClick={() => answerFix(true)}>
              Always
            </button>
            <button className="btn btn-plain" onClick={() => answerFix(false)}>
              Just this once
            </button>
          </div>
        )}

        <div className="sheet-actions">
          <button
            className="act act-main"
            onClick={insert}
            disabled={text.trim() === ""}
          >
            {targetName ? `Insert into ${targetName}` : "Insert"}
            <span className="keys">⌘↵</span>
          </button>
          <button className="act" onClick={copy} disabled={text.trim() === ""}>
            Copy
          </button>
          <div className="more" ref={moreRef}>
            <button
              ref={moreButtonRef}
              className="act"
              aria-haspopup="true"
              aria-expanded={menuOpen}
              onClick={() => setMenuOpen((o) => !o)}
            >
              More
            </button>
            {menuOpen && (
              <div
                className="more-list"
                role="group"
                aria-label="More for this take"
              >
                <button
                  onClick={() =>
                    run(
                      () => api.transcribeAgain(take.id),
                      "Transcribing again…",
                    )
                  }
                >
                  Transcribe again
                </button>
                <button
                  disabled={!hasWords}
                  onClick={() =>
                    run(() => api.cleanAgain(take.id), "Cleaning up…")
                  }
                >
                  Clean up again
                </button>
                <button onClick={remove}>Delete this take…</button>
              </div>
            )}
          </div>
          <span className="spacer" />
          <span className="change-note">
            {hasWords ? changeNote(source, detail.transcript ?? "", text) : ""}
          </span>
        </div>
      </div>
    </main>
  );
}

/** The quiet dashed note: why the sheet is not showing what the dial says,
 *  and the one thing to do about it. Never a warning block. */
function Aside({
  detail,
  level,
  force,
  working,
  settings,
  onForce,
  onRewrite,
  onClean,
  onRetry,
  onBringBack,
  openSettings,
}: {
  detail: TakeDetail;
  level: LevelName;
  force: boolean;
  working: "clean" | "rewrite" | null;
  settings: Settings | null;
  onForce: () => void;
  onRewrite: () => void;
  onClean: () => void;
  onRetry: () => void;
  onBringBack: () => void;
  openSettings: () => void;
}) {
  const note = (
    message: string,
    action?: { label: string; run: () => void },
  ) => (
    <div className="aside">
      <span>{message}</span>
      {action && (
        <button className="btn" onClick={action.run}>
          {action.label}
        </button>
      )}
    </div>
  );

  if (detail.row.discarded) {
    return note(
      "You discarded this take. It is kept for a day in case that was a slip.",
      {
        label: "Bring it back",
        run: onBringBack,
      },
    );
  }
  if (detail.transcript === null) {
    if (detail.row.status === "failed") {
      return note("Your audio is safe. Turning it into words didn't finish.", {
        label: "Try again",
        run: onRetry,
      });
    }
    return null;
  }
  if (level === "rewrite") {
    if (detail.rewrite !== null && detail.rewrite_issues) {
      return note(
        `Stayed at Clean. The rewrite ${setAsideReason(detail.rewrite_issues)}, so it was set aside.`,
        { label: force ? "Back to Clean" : "Show it anyway", run: onForce },
      );
    }
    if (detail.rewrite === null) {
      if (working === "rewrite")
        return note("Rewriting. Showing Clean until it is back.");
      if (settings !== null && !settings.rewrite_enabled) {
        return note("Rewrite is turned off. Showing Clean.", {
          label: "Open Settings",
          run: openSettings,
        });
      }
      if (settings !== null && settings.rewrite_key_present === false) {
        return note(
          "Rewrite needs your Anthropic key, which isn't saved yet. Showing Clean.",
          {
            label: "Open Settings",
            run: openSettings,
          },
        );
      }
      return note(
        "Not rewritten yet. Rewriting sends the text of this take to Claude, never audio.",
        {
          label: "Rewrite this take",
          run: onRewrite,
        },
      );
    }
    return null;
  }
  if (level === "clean") {
    if (detail.polish !== null && detail.polish_issues) {
      return note(
        `Stayed as spoken. The clean-up ${setAsideReason(detail.polish_issues)}, so it was set aside.`,
        { label: force ? "Back to as spoken" : "Show it anyway", run: onForce },
      );
    }
    if (detail.polish === null) {
      if (working === "clean")
        return note(
          "Cleaning up. Showing your words as spoken until it is done.",
        );
      return note("No Clean version yet. Showing your words as spoken.", {
        label: "Clean it up",
        run: onClean,
      });
    }
  }
  return null;
}
