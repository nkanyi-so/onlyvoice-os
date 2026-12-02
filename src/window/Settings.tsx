// Settings, as plain rows. Engineering detail is behind "Advanced".
import { useCallback, useEffect, useId, useState } from "react";
import { api, type LevelName, type Settings, type WordFix } from "../lib/api";
import { Dial, type DialOption } from "../ui/Dial";
import "../styles/settings.css";

/** The fixed choices for a number setting, plus the stored value when it is
 *  something else (set in an earlier version), so it never looks unset. */
function withStored(
  options: Array<DialOption<string>>,
  stored: string,
  label: (v: string) => string,
): Array<DialOption<string>> {
  if (options.some((o) => o.value === stored)) return options;
  return [...options, { value: stored, label: label(stored) }];
}

const ENGINE_NAMES: Record<string, string> = {
  "whisper-large-v3-turbo-q5": "Whisper turbo",
  "parakeet-tdt-0.6b-v3-int8": "Parakeet v3",
};

export function SettingsView({
  say,
  onChange,
}: {
  say: (message: string) => void;
  onChange: () => void;
}) {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [words, setWords] = useState<string[]>([]);
  const [fixes, setFixes] = useState<WordFix[]>([]);
  const [adding, setAdding] = useState<boolean>(false);
  const [newWord, setNewWord] = useState<string>("");

  const load = useCallback(async () => {
    setSettings(await api.settings(true).catch(() => null));
    setWords(await api.words().catch(() => []));
    setFixes(await api.wordFixes().catch(() => []));
  }, []);
  useEffect(() => {
    load();
  }, [load]);

  const set = async (key: string, value: string) => {
    await api.set(key, value).catch((e) => say(String(e)));
    await load();
    onChange();
  };

  const addWord = async () => {
    const word = newWord.trim();
    setAdding(false);
    setNewWord("");
    if (word === "") return;
    await api.addWord(word).catch((e) => say(String(e)));
    load();
  };

  const answer = async (fix: WordFix, status: WordFix["status"]) => {
    await api.setWordFix(fix.id, status).catch((e) => say(String(e)));
    load();
  };

  if (settings === null) return <main className="settings" aria-busy="true" />;

  const levelOptions: Array<DialOption<LevelName>> = [
    { value: "as_spoken", label: "As spoken" },
    { value: "clean", label: "Clean" },
    {
      value: "rewrite",
      label: "Rewrite",
      disabled: !settings.rewrite_enabled,
      why: "Rewrite is turned off below",
    },
  ];
  const thresholdOptions = withStored(
    [
      { value: "15", label: "15 s" },
      { value: "45", label: "45 s" },
      { value: "90", label: "90 s" },
      { value: "0", label: "Never" },
    ],
    settings.insert_threshold_secs,
    (v) => `${v} s`,
  );
  const retentionOptions = withStored(
    [
      { value: "7", label: "7 days" },
      { value: "90", label: "90 days" },
      { value: "0", label: "Forever" },
    ],
    settings.audio_retention_days,
    (v) => `${v} days`,
  );

  return (
    <main className="settings">
      <h1>Settings</h1>

      <section>
        <h2>Dictation</h2>
        <div className="row">
          <span className="row-label">
            Hold to talk
            {settings.hotkey_problem && (
              <small>{settings.hotkey_problem}</small>
            )}
          </span>
          <span className="keycap">⌥ Space</span>
        </div>
        <div className="row">
          <span className="row-label">
            When you let go
            <small>Add ⇧ to the hotkey for the other level, once.</small>
          </span>
          <Dial
            label="Default level"
            size="compact"
            options={levelOptions}
            value={settings.default_level}
            onPick={(v) => set("default_level", v)}
          />
        </div>
        <div className="row">
          <span className="row-label">
            Paste straight in when a take is under
            <small>
              Longer takes open here first, so you can read before sending.
            </small>
          </span>
          <Dial
            label="Paste threshold"
            size="compact"
            options={thresholdOptions}
            value={settings.insert_threshold_secs}
            onPick={(v) => set("insert_threshold_secs", v)}
          />
        </div>
      </section>

      <section className="gapped">
        <h2>Words it should know</h2>
        <div className="chips">
          {words.map((word) => (
            <span key={word} className="chip">
              {word}
              <button
                className="chip-x"
                aria-label={`Remove ${word}`}
                onClick={async () => {
                  await api.removeWord(word).catch((e) => say(String(e)));
                  load();
                }}
              >
                ×
              </button>
            </span>
          ))}
          {adding ? (
            <form
              onSubmit={(e) => {
                e.preventDefault();
                addWord();
              }}
            >
              <input
                className="chip-input"
                aria-label="A word it should know"
                autoFocus
                value={newWord}
                onChange={(e) => setNewWord(e.target.value)}
                onBlur={addWord}
                onKeyDown={(e) => {
                  if (e.key === "Escape") {
                    setNewWord("");
                    setAdding(false);
                  }
                }}
              />
            </form>
          ) : (
            <button className="chip-add" onClick={() => setAdding(true)}>
              Add a word
            </button>
          )}
        </div>
        <div className="learned">
          <div className="learned-head">Learned from your edits</div>
          {fixes.length === 0 && (
            <div className="learned-row">
              <span className="pair sub">
                Nothing yet. When you fix a word in a take, it shows up here.
              </span>
            </div>
          )}
          {fixes.map((fix) => (
            <div key={fix.id} className="learned-row">
              <span className="pair">
                <s>{fix.heard}</s>&nbsp;&nbsp;{fix.meant}
              </span>
              <span className="times">
                {fix.hits} {fix.hits === 1 ? "time" : "times"}
              </span>
              {fix.status === "approved" ? (
                <>
                  <span className="auto">
                    {fix.auto_applicable
                      ? "Fixing automatically"
                      : "Kept as a word it should know"}
                  </span>
                  <button
                    className="btn btn-plain"
                    onClick={() => answer(fix, "suggested")}
                  >
                    Undo
                  </button>
                </>
              ) : (
                <>
                  <button
                    className="btn btn-solid"
                    onClick={() => answer(fix, "approved")}
                  >
                    {fix.auto_applicable ? "Always fix" : "Remember the word"}
                  </button>
                  <button
                    className="btn btn-plain"
                    onClick={() => answer(fix, "rejected")}
                  >
                    Ignore
                  </button>
                </>
              )}
            </div>
          ))}
        </div>
      </section>

      <section>
        <h2>Where each step runs</h2>
        <div className="row">
          <span className="row-label">Recording and transcription</span>
          <span className="here">This Mac, always</span>
        </div>
        <div className="row">
          <span className="row-label">
            Clean
            {settings.polish_enabled === "false" && (
              <small>
                Turned off, so takes come out as spoken and nothing is cleaned
                up.
              </small>
            )}
          </span>
          {settings.polish_enabled === "false" ? (
            <button
              className="btn"
              onClick={() => set("polish_enabled", "true")}
            >
              Turn on
            </button>
          ) : (
            <span className="here">This Mac</span>
          )}
        </div>
        <div className="row">
          <span className="row-label">
            Rewrite
            <small>
              Sends the text of that one take, never audio. Your own key, kept
              in Keychain.
            </small>
            {settings.rewrite_enabled &&
              settings.rewrite_key_present === false && (
                <small>
                  No key saved yet, so Clean is used. Add your key under
                  Advanced.
                </small>
              )}
          </span>
          <Dial
            label="Rewrite model"
            size="compact"
            options={[
              { value: "true", label: "Claude" },
              { value: "false", label: "Off" },
            ]}
            value={settings.rewrite_enabled ? "true" : "false"}
            onPick={(v) => set("rewrite_enabled", v)}
          />
        </div>
      </section>

      <section>
        <h2>Keeping things</h2>
        <div className="row">
          <span className="row-label">
            Keep audio for
            <small>Your words are kept until you delete them.</small>
          </span>
          <Dial
            label="Audio retention"
            size="compact"
            options={retentionOptions}
            value={settings.audio_retention_days}
            onPick={(v) => set("audio_retention_days", v)}
          />
        </div>
      </section>

      {/* index.html#settings-advanced opens with this section showing. */}
      <details
        className="advanced"
        open={window.location.hash === "#settings-advanced" || undefined}
      >
        <summary>Advanced: speech model, local model, memory use</summary>
        <p>
          {ENGINE_NAMES[settings.asr_engine] ?? settings.asr_engine} for speech
          {settings.asr_engine.startsWith("whisper")
            ? ", chosen by a measured test on your own recordings"
            : ""}
          . A small local model for Clean, kept in memory for{" "}
          {settings.polish_keepalive_min} minutes after use.
        </p>
        <Advanced settings={settings} set={set} say={say} reload={load} />
      </details>
    </main>
  );
}

function TextSetting({
  label,
  hint,
  value,
  onSave,
  secret = false,
  placeholder,
}: {
  label: string;
  hint?: string;
  value: string;
  onSave: (value: string) => void;
  secret?: boolean;
  placeholder?: string;
}) {
  const id = useId();
  const [text, setText] = useState<string>(value);
  useEffect(() => setText(value), [value]);
  const dirty = text.trim() !== "" && text.trim() !== value;
  return (
    <form
      className="row"
      onSubmit={(e) => {
        e.preventDefault();
        if (!dirty) return;
        onSave(text.trim());
        if (secret) setText("");
      }}
    >
      <label className="row-label" htmlFor={id}>
        {label}
        {hint && <small>{hint}</small>}
      </label>
      <span className="field">
        <input
          id={id}
          type={secret ? "password" : "text"}
          value={text}
          placeholder={placeholder}
          spellCheck={false}
          autoComplete="off"
          autoCapitalize="off"
          onChange={(e) => setText(e.target.value)}
        />
        <button type="submit" className="btn" disabled={!dirty}>
          Save
        </button>
      </span>
    </form>
  );
}

function Advanced({
  settings,
  set,
  say,
  reload,
}: {
  settings: Settings;
  set: (key: string, value: string) => Promise<void>;
  say: (message: string) => void;
  reload: () => Promise<void>;
}) {
  return (
    <div className="advanced-body">
      <div className="row">
        <span className="row-label">
          Speech model
          <small>Changes apply the next time OnlyVoice starts.</small>
        </span>
        <Dial
          label="Speech model"
          size="compact"
          options={Object.entries(ENGINE_NAMES).map(([value, label]) => ({
            value,
            label,
          }))}
          value={settings.asr_engine}
          onPick={(v) => set("asr_engine", v)}
        />
      </div>
      <TextSetting
        label="Local model for Clean"
        hint={
          settings.ollama_available
            ? `Any model in Ollama on this Mac. Running now: ${settings.polish_model_running}.`
            : "Ollama isn't running, so takes come out as spoken until it is."
        }
        value={settings.polish_model}
        onSave={(v) => set("polish_model", v)}
      />
      <div className="row">
        <span className="row-label">
          Keep the local model in memory for
          <small>Longer is faster through the day and holds about 3 GB.</small>
        </span>
        <Dial
          label="Memory use"
          size="compact"
          options={[
            { value: "5", label: "5 min" },
            { value: "30", label: "30 min" },
            { value: "60", label: "1 hour" },
          ]}
          value={settings.polish_keepalive_min}
          onPick={(v) => set("polish_keepalive_min", v)}
        />
      </div>
      <TextSetting
        label="Anthropic key for Rewrite"
        hint={
          settings.rewrite_key_present
            ? "A key is saved in your Keychain. It is never shown again."
            : "Kept in your Keychain, never in a file. Without one, Rewrite is unavailable and Clean is used."
        }
        value=""
        secret
        placeholder={
          settings.rewrite_key_present
            ? "Replace the saved key"
            : "Paste your key"
        }
        onSave={async (key) => {
          await api
            .saveKey(key)
            .then(() => say("Key saved in your Keychain"))
            .catch((e) => say(String(e)));
          reload();
        }}
      />
      {settings.rewrite_key_present && (
        <div className="row">
          <span className="row-label">Remove the saved key</span>
          <button
            className="btn"
            onClick={async () => {
              await api.removeKey().catch((e) => say(String(e)));
              reload();
            }}
          >
            Remove
          </button>
        </div>
      )}
      <TextSetting
        label="Model for Rewrite"
        hint="A Claude model id."
        value={settings.rewrite_model}
        onSave={(v) => set("rewrite_model", v)}
      />
      <div className="row">
        <span className="row-label">
          Learn from edits you have already made
          <small>
            Looks through past edits for word fixes. Nothing is applied until
            you say so.
          </small>
        </span>
        <button
          className="btn"
          onClick={async () => {
            const [found] = await api
              .learnFromHistory()
              .catch(() => [0, 0] as [number, number]);
            say(
              found === 0
                ? "No word fixes found in past edits"
                : `Found ${found} word fixes`,
            );
            reload();
          }}
        >
          Look now
        </button>
      </div>
      <div
        className="row"
        style={{ flexDirection: "column", alignItems: "stretch" }}
      >
        {/* In this stacked row the label's 240px basis would be a height. */}
        <span className="row-label" style={{ flex: "none" }}>
          Network
          <small>
            These are the only places OnlyVoice connects to. Audio is never sent
            anywhere.
          </small>
        </span>
        <table className="hosts">
          <thead>
            <tr>
              <th scope="col">Host</th>
              <th scope="col">What goes there</th>
            </tr>
          </thead>
          <tbody>
            {settings.network.map((n) => (
              <tr key={n.host}>
                <td>{n.host}</td>
                <td>{n.what}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}
