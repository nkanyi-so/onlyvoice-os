// Every state of the pill on one page, drawn by the same component the app
// uses. Opened with index.html#pill-states; used for the README picture and
// for checking the states by eye without recording anything.
import { PillView, type PillFace } from "./Pill";

const LIVELY = [
  0.78, 1, 0.33, 0.22, 0.89, 0.56, 0.33, 0.33, 0.11, 0.22, 1, 0.11, 0.78, 0.44,
  1, 0.56, 0.33, 1,
];

const base: PillFace = {
  phase: "listening",
  level: "clean",
  elapsed: 7,
  bars: LIVELY,
  paused: false,
  handsFree: false,
  notice: null,
  insertedInto: null,
  readyLength: 0,
  canUndo: true,
};

const STATES: Array<{ caption: string; face: PillFace }> = [
  { caption: "Listening, will come out Clean", face: base },
  {
    caption: "Listening with ⇧ held, will come out as a Rewrite",
    face: { ...base, level: "rewrite", elapsed: 41 },
  },
  { caption: "Working", face: { ...base, phase: "cleaning" } },
  {
    caption: "Done, short take",
    face: { ...base, phase: "inserted", insertedInto: "Slack" },
  },
  {
    caption: "Done, long take",
    face: { ...base, phase: "ready", readyLength: 312 },
  },
  { caption: "Something went wrong", face: { ...base, phase: "trouble" } },
  { caption: "Paused", face: { ...base, paused: true, elapsed: 95 } },
  { caption: "Discarded", face: { ...base, phase: "discarded" } },
];

export default function PillStates() {
  return (
    <div
      className="pill-still"
      style={{
        fontFamily: '"Geist Variable", Geist, system-ui, sans-serif',
        minHeight: "100vh",
        boxSizing: "border-box",
        padding: 56,
        background: "#33373D",
        display: "grid",
        gridTemplateColumns: "repeat(2, minmax(0, 1fr))",
        columnGap: 40,
        rowGap: 36,
        alignContent: "start",
      }}
    >
      {STATES.map(({ caption, face }) => (
        <div
          key={caption}
          style={{
            display: "flex",
            flexDirection: "column",
            alignItems: "flex-start",
            gap: 10,
          }}
        >
          <span style={{ fontSize: 13, color: "#C9CBD1" }}>{caption}</span>
          <PillView face={face} onTryAgain={() => {}} onUndo={() => {}} />
        </div>
      ))}
    </div>
  );
}
