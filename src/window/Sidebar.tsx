// The slim list of takes, grouped by day. Search and "jump to a day" stay
// at the top, the way to discarded takes stays at the bottom, and only the
// list between them scrolls.
import { useEffect, useRef } from "react";
import type { Take } from "../lib/api";
import {
  byDay,
  monthLabel,
  spokenLength,
  timeOfDay,
  type DayCount,
} from "../lib/format";

function takeTitle(take: Take): string {
  if (take.title && take.title.trim() !== "") return take.title;
  if (take.first_line && take.first_line.trim() !== "") return take.first_line;
  if (take.status === "transcribing" || take.status === "recording")
    return "Transcribing…";
  if (take.status === "failed") return "Not transcribed yet";
  return "Nothing said";
}

function takeMeta(take: Take): string {
  const base = `${timeOfDay(take.started_at_ms)} · ${spokenLength(take.duration_secs)}`;
  if (take.discarded && take.discard_expires_at_ms !== null) {
    const hours = Math.max(
      1,
      Math.round((take.discard_expires_at_ms - Date.now()) / 3_600_000),
    );
    return `${base} · gone in ${hours} h`;
  }
  if (take.status === "failed") return `${base} · audio safe`;
  return base;
}

const countLabel = (n: number): string => (n === 1 ? "1 take" : `${n} takes`);

/** The days to jump to, under their months. */
function byMonth(days: DayCount[]): Array<{ month: string; days: DayCount[] }> {
  const months: Array<{ month: string; days: DayCount[] }> = [];
  for (const day of days) {
    const month = monthLabel(day.start);
    const last = months[months.length - 1];
    if (last && last.month === month) last.days.push(day);
    else months.push({ month, days: [day] });
  }
  return months;
}

export function Sidebar({
  takes,
  openId,
  search,
  onSearch,
  showDiscarded,
  onShowDiscarded,
  onPick,
  days,
  jump,
  onJump,
  hasMore,
  onMore,
  discardedCount,
}: {
  takes: Take[];
  openId: string | null;
  search: string;
  onSearch: (q: string) => void;
  showDiscarded: boolean;
  onShowDiscarded: (on: boolean) => void;
  onPick: (id: string) => void;
  /** Every day there are takes for, loaded or not. */
  days: DayCount[];
  /** Set after a jump: scroll to this day once it is in the list. */
  jump: { start: number; n: number } | null;
  onJump: (dayStart: number) => void;
  hasMore: boolean;
  onMore: () => void;
  discardedCount: number;
}) {
  const groups = byDay(takes, (t) => t.started_at_ms);
  const searching = search.trim() !== "";
  const canJump = !searching && !showDiscarded && days.length > 1;
  const totalOn = new Map(days.map((d) => [d.start, d.count]));

  const listRef = useRef<HTMLDivElement | null>(null);
  const moreRef = useRef<HTMLButtonElement | null>(null);

  // After a jump, bring that day's heading to the top of the list.
  useEffect(() => {
    if (jump === null) return;
    const list = listRef.current;
    const heading = list?.querySelector<HTMLElement>(
      `[data-day="${jump.start}"]`,
    );
    // The day's section, not its heading: a heading that is stuck at the
    // top reports where it is stuck, not where its day begins.
    const section = heading?.parentElement;
    if (list && section) list.scrollTop = section.offsetTop;
  }, [jump]);

  // Load earlier takes as the end of the list comes into view. The button
  // itself stays for the keyboard.
  const onMoreRef = useRef(onMore);
  useEffect(() => {
    onMoreRef.current = onMore;
  }, [onMore]);
  useEffect(() => {
    const list = listRef.current;
    const more = moreRef.current;
    if (!hasMore || !list || !more) return;
    const watcher = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) onMoreRef.current();
      },
      { root: list, rootMargin: "200px" },
    );
    watcher.observe(more);
    return () => watcher.disconnect();
  }, [hasMore, takes.length]);

  // Up and down arrows move through the takes.
  const onKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    const rows = Array.from(
      e.currentTarget.querySelectorAll<HTMLButtonElement>("button.take"),
    );
    const at = rows.findIndex((row) => row === document.activeElement);
    if (at === -1) return;
    const next = rows[at + (e.key === "ArrowDown" ? 1 : -1)];
    if (!next) return;
    e.preventDefault();
    next.focus();
  };

  return (
    <nav aria-label="Takes" className="takes">
      <div className="takes-top">
        <label className="takes-search">
          <span className="sr-only">Search your takes</span>
          <input
            type="search"
            placeholder="Search your words"
            value={search}
            onChange={(e) => onSearch(e.target.value)}
          />
        </label>
        {canJump && (
          <label className="takes-jump">
            <span className="sr-only">Jump to a day</span>
            <select
              value=""
              onChange={(e) => {
                if (e.target.value !== "") onJump(Number(e.target.value));
              }}
            >
              <option value="" disabled>
                Jump to a day
              </option>
              {byMonth(days).map((m) => (
                <optgroup key={m.month} label={m.month}>
                  {m.days.map((d) => (
                    <option key={d.start} value={d.start}>
                      {d.day} · {countLabel(d.count)}
                    </option>
                  ))}
                </optgroup>
              ))}
            </select>
          </label>
        )}
      </div>

      <div className="takes-list" ref={listRef} onKeyDown={onKeyDown}>
        {groups.length === 0 && (
          <div className="takes-empty">
            {showDiscarded
              ? "No discarded takes."
              : searching
                ? "Nothing matches."
                : "Your takes will show up here."}
          </div>
        )}
        {groups.map((group) => (
          <section
            key={group.start}
            aria-label={group.day}
            className="day-group"
          >
            <h2 className="day" data-day={group.start}>
              <span>{group.day}</span>
              <span className="day-count">
                {countLabel(
                  searching || showDiscarded
                    ? group.items.length
                    : (totalOn.get(group.start) ?? group.items.length),
                )}
              </span>
            </h2>
            {group.items.map((take) => (
              <button
                key={take.id}
                className="take"
                aria-current={take.id === openId}
                onClick={() => onPick(take.id)}
              >
                <span className="take-title">{takeTitle(take)}</span>
                <span className="take-meta">{takeMeta(take)}</span>
              </button>
            ))}
          </section>
        ))}
        {hasMore && (
          <button ref={moreRef} className="takes-more" onClick={onMore}>
            Show earlier takes
          </button>
        )}
      </div>

      <div className="takes-foot">
        <button
          aria-pressed={showDiscarded}
          onClick={() => onShowDiscarded(!showDiscarded)}
        >
          {showDiscarded
            ? "Back to your takes"
            : discardedCount > 0
              ? `Discarded takes · ${discardedCount}`
              : "Discarded takes"}
        </button>
      </div>
    </nav>
  );
}
