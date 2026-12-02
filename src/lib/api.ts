// Everything the window and the pill ask of the Rust side, in one place.
import { invoke } from "@tauri-apps/api/core";

export type Take = {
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

export type TakeDetail = {
  row: Take;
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
  /** True once this take's text was sent for a rewrite, whatever came back. */
  rewrite_sent: boolean;
  rewrite: string | null;
  rewrite_model: string | null;
  rewrite_issues: string | null;
};

export type LevelName = "as_spoken" | "clean" | "rewrite";

export type NetworkHost = { host: string; what: string };

export type Settings = {
  insert_threshold_secs: string;
  audio_retention_days: string;
  asr_engine: string;
  polish_keepalive_min: string;
  polish_model: string;
  polish_model_running: string;
  ollama_available: boolean;
  default_level: LevelName;
  /** "false" only where an earlier version's switch left the clean-up off. */
  polish_enabled: string;
  rewrite_enabled: boolean;
  /** null: not known yet (the Keychain is only read when settings is open). */
  rewrite_key_present: boolean | null;
  /** Set when a hotkey could not be registered at launch. */
  hotkey_problem: string | null;
  rewrite_model: string;
  network: NetworkHost[];
  hotkey: string;
};

/** A word fix learned from an edit. */
export type WordFix = {
  id: string;
  heard: string;
  meant: string;
  hits: number;
  status: "suggested" | "approved" | "rejected";
  auto_applicable: boolean;
};

export const api = {
  /** The newest `limit` takes; with `sinceMs`, as many as reach back to it. */
  takes: (
    search: string,
    discarded: boolean,
    limit: number,
    sinceMs: number | null,
  ): Promise<Take[]> =>
    invoke<Take[]>("ui_list_recordings", {
      search: search.trim() === "" ? null : search,
      limit,
      discarded,
      sinceMs,
    }),
  /** When every kept (or discarded) take started, newest first. */
  takeTimes: (discarded: boolean): Promise<number[]> =>
    invoke<number[]>("ui_take_times", { discarded }),
  take: (id: string): Promise<TakeDetail> =>
    invoke<TakeDetail>("ui_recording_detail", { id }),
  /** Saving an edit returns the word fixes it could make permanent. */
  saveSpoken: (transcriptId: string, text: string): Promise<void> =>
    invoke<void>("ui_save_transcript_edit", { transcriptId, text }),
  savePolished: (polishId: string, text: string): Promise<void> =>
    invoke<void>("ui_save_polish_edit", { polishId, text }),
  cleanAgain: (id: string): Promise<void> => invoke("ui_repolish", { id }),
  rewrite: (id: string): Promise<void> => invoke("ui_rewrite", { id }),
  transcribeAgain: (id: string): Promise<void> =>
    invoke("ui_retranscribe", { id }),
  remove: (id: string): Promise<void> => invoke("ui_delete_recording", { id }),
  bringBack: (id: string): Promise<void> =>
    invoke("ui_recover_discarded", { id }),
  insert: (text: string): Promise<void> => invoke("ui_review_insert", { text }),
  copy: (text: string): Promise<void> => invoke("ui_copy", { text }),
  /** `checkKey` reads the Keychain, so only settings asks for it. */
  settings: (checkKey: boolean): Promise<Settings> =>
    invoke<Settings>("ui_get_settings", { checkKey }),
  /** An edit has settled: record its word fixes, get back the ones to offer. */
  learnFromEdit: (before: string, after: string): Promise<WordFix[]> =>
    invoke<WordFix[]>("ui_learn_from_edit", { before, after }),
  set: (key: string, value: string): Promise<void> =>
    invoke("ui_set_setting", { key, value }),
  words: (): Promise<string[]> => invoke<string[]>("ui_dictionary"),
  addWord: (phrase: string): Promise<void> =>
    invoke("ui_dictionary_add", { phrase }),
  removeWord: (phrase: string): Promise<void> =>
    invoke("ui_dictionary_remove", { phrase }),
  wordFixes: (): Promise<WordFix[]> => invoke<WordFix[]>("ui_corrections"),
  setWordFix: (id: string, status: WordFix["status"]): Promise<void> =>
    invoke("ui_set_correction", { id, status }),
  learnFromHistory: (): Promise<[number, number]> =>
    invoke<[number, number]>("ui_learn_from_history"),
  saveKey: (key: string): Promise<void> =>
    invoke("ui_rewrite_key_set", { key }),
  removeKey: (): Promise<void> => invoke("ui_rewrite_key_clear"),
};
