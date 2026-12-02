// The slim list of takes, grouped by day, with search on top.
import type { Take } from "../lib/api";
import { byDay, spokenLength, timeOfDay } from "../lib/format";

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

export function Sidebar({
  takes,
  openId,
  search,
  onSearch,
  showDiscarded,
  onShowDiscarded,
  onPick,
}: {
  takes: Take[];
  openId: string | null;
  search: string;
  onSearch: (q: string) => void;
  showDiscarded: boolean;
  onShowDiscarded: (on: boolean) => void;
  onPick: (id: string) => void;
}) {
  const groups = byDay(takes, (t) => t.started_at_ms);
  return (
    <nav aria-label="Takes" className="takes">
      <label className="takes-search">
        <span className="sr-only">Search your takes</span>
        <input
          type="search"
          placeholder="Search your words"
          value={search}
          onChange={(e) => onSearch(e.target.value)}
        />
      </label>
      {groups.length === 0 && (
        <div className="takes-empty">
          {showDiscarded
            ? "No discarded takes."
            : search.trim() !== ""
              ? "Nothing matches."
              : "Your takes will show up here."}
        </div>
      )}
      {groups.map((group) => (
        <div
          key={group.day}
          role="group"
          aria-label={group.day}
          style={{ display: "contents" }}
        >
          <div className="day">{group.day}</div>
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
        </div>
      ))}
      <div className="takes-foot">
        <button
          aria-pressed={showDiscarded}
          onClick={() => onShowDiscarded(!showDiscarded)}
        >
          {showDiscarded ? "Back to your takes" : "Discarded takes"}
        </button>
      </div>
    </nav>
  );
}
