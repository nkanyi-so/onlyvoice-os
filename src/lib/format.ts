// Wording for times, lengths and change notes. Pure functions.

/** "22 s", "1 min 04 s", "5 min 12 s". */
export function spokenLength(secs: number): string {
  const total = Math.max(0, Math.round(secs));
  const m = Math.floor(total / 60);
  const s = total % 60;
  if (m === 0) return `${s} s`;
  return `${m} min ${s.toString().padStart(2, "0")} s`;
}

/** "5:12" for the pill. */
export function clock(secs: number): string {
  const total = Math.max(0, Math.floor(secs));
  return `${Math.floor(total / 60)}:${(total % 60).toString().padStart(2, "0")}`;
}

export function timeOfDay(ms: number): string {
  return new Date(ms).toLocaleTimeString(undefined, {
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  });
}

/** Local midnight of the day `ms` falls on. */
export function startOfDay(ms: number): number {
  const d = new Date(ms);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

/** "Today", "Yesterday", "Mon 30 Nov", or "Mon 30 Nov 2025" for another year. */
export function dayLabel(ms: number, now: number = Date.now()): string {
  const days = Math.round((startOfDay(now) - startOfDay(ms)) / 86_400_000);
  if (days <= 0) return "Today";
  if (days === 1) return "Yesterday";
  const sameYear = new Date(ms).getFullYear() === new Date(now).getFullYear();
  return new Date(ms).toLocaleDateString(undefined, {
    weekday: "short",
    day: "numeric",
    month: "short",
    ...(sameYear ? {} : { year: "numeric" }),
  });
}

/** "December 2026". */
export function monthLabel(ms: number): string {
  return new Date(ms).toLocaleDateString(undefined, {
    month: "long",
    year: "numeric",
  });
}

export type DayGroup<T> = { start: number; day: string; items: T[] };

/** Group items by day, newest day first, keeping the order within a day. */
export function byDay<T>(
  items: T[],
  when: (item: T) => number,
  now: number = Date.now(),
): Array<DayGroup<T>> {
  const groups: Array<DayGroup<T>> = [];
  for (const item of items) {
    const start = startOfDay(when(item));
    const last = groups[groups.length - 1];
    if (last && last.start === start) last.items.push(item);
    else groups.push({ start, day: dayLabel(start, now), items: [item] });
  }
  return groups;
}

export type DayCount = { start: number; day: string; count: number };

/** The days there are takes for, with how many, from their start times. */
export function daysOf(times: number[], now: number = Date.now()): DayCount[] {
  return byDay(times, (t) => t, now).map((g) => ({
    start: g.start,
    day: g.day,
    count: g.items.length,
  }));
}

export function audioNote(
  audioDeleted: boolean,
  retentionDays: string,
): string {
  if (audioDeleted) return "audio deleted, words kept";
  if (retentionDays === "0") return "audio kept on this Mac";
  return `audio kept on this Mac for ${retentionDays} days`;
}

const words = (text: string): string[] =>
  text.toLowerCase().match(/[\p{L}\p{N}']+/gu) ?? [];

/** Sounds and phrases that carry no meaning. Counted, never guessed at. */
const FILLER_WORDS = new Set([
  "um",
  "uh",
  "er",
  "erm",
  "ah",
  "hmm",
  "mm",
  "uhm",
  "umm",
]);
const FILLER_PHRASES = ["you know", "i mean", "kind of", "sort of"];

export function countFillers(text: string): number {
  const list = words(text);
  let n = list.filter((w) => FILLER_WORDS.has(w)).length;
  const joined = ` ${list.join(" ")} `;
  for (const phrase of FILLER_PHRASES)
    n += joined.split(` ${phrase} `).length - 1;
  return n;
}

/** How much shorter `after` is than `before`, as a whole percentage. */
export function percentShorter(before: string, after: string): number {
  const b = words(before).length;
  if (b === 0) return 0;
  return Math.round(((b - words(after).length) / b) * 100);
}

/**
 * The short note under a take: what this level did to the words. Only
 * things that can be counted are claimed.
 */
export function changeNote(
  level: "spoken" | "clean" | "rewrite",
  spoken: string,
  shown: string,
): string {
  if (level === "spoken" || spoken.trim() === shown.trim()) return "No changes";
  const shorter = percentShorter(spoken, shown);
  if (level === "clean") {
    const removed = Math.max(0, countFillers(spoken) - countFillers(shown));
    if (removed > 0)
      return `Removed ${removed} ${removed === 1 ? "filler" : "fillers"}`;
    return shorter >= 3 ? `${shorter}% shorter` : "Lightly tidied";
  }
  if (shorter >= 3) return `Rewritten, ${shorter}% shorter`;
  if (shorter <= -3) return `Rewritten, ${-shorter}% longer`;
  return "Rewritten, about the same length";
}

/** Turn the checker's short reasons into the middle of a sentence. */
export function setAsideReason(issues: string): string {
  const map: Record<string, string> = {
    "answered instead of polishing":
      "started answering or carrying out what you said instead of tidying your words",
    "didn't match what you said": "drifted from what you said",
    "looked cut off": "was cut off part-way",
    "lost your voice": "stopped sounding like you",
    "length looked wrong": "came out the wrong length",
    "leaked formatting": "came back with formatting marks",
  };
  const parts = issues
    .split(",")
    .map((p) => p.trim())
    .filter((p) => p !== "")
    .map((p) => map[p] ?? p);
  if (parts.length === 0) return "did not pass its checks";
  if (parts.length === 1) return parts[0];
  return `${parts.slice(0, -1).join(", ")} and ${parts[parts.length - 1]}`;
}
