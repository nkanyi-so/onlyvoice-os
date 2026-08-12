//! Versioned schema with forward-only migrations (DECISIONS #4: versioned
//! from day 1 — the phase-2 phone client syncs against this shape).

use rusqlite::Connection;

use crate::Result;

pub const CURRENT_VERSION: i64 = 4;

const V1: &str = r#"
CREATE TABLE accounts (
  id            TEXT PRIMARY KEY,
  display_name  TEXT NOT NULL,
  created_at_ms INTEGER NOT NULL,
  -- argon2id PHC string; NULL = app lock disabled for this account
  password_hash TEXT,
  -- Ed25519 public key (32 bytes). The private key lives in the KeyStore
  -- (macOS Keychain), NEVER in this database.
  public_key    BLOB NOT NULL
);

CREATE TABLE recordings (
  id              TEXT PRIMARY KEY,        -- == session dir name (uuidv7)
  account_id      TEXT NOT NULL REFERENCES accounts(id),
  title           TEXT,
  started_at_ms   INTEGER NOT NULL,
  stopped_at_ms   INTEGER,
  duration_secs   REAL NOT NULL DEFAULT 0,
  status          TEXT NOT NULL CHECK (status IN
                    ('recording','recovering','transcribing','done','failed')),
  session_dir     TEXT NOT NULL,
  source_device   TEXT,
  faulted         INTEGER NOT NULL DEFAULT 0,
  -- set when retention has deleted the audio files (text is kept)
  audio_deleted_at_ms INTEGER
);
CREATE INDEX idx_recordings_account ON recordings(account_id, started_at_ms DESC);

CREATE TABLE transcripts (
  id             TEXT PRIMARY KEY,
  recording_id   TEXT NOT NULL REFERENCES recordings(id) ON DELETE CASCADE,
  engine         TEXT NOT NULL,             -- e.g. 'parakeet-tdt-0.6b-v3'
  text           TEXT NOT NULL,
  -- JSON array of {start_s, end_s, text, confidence}; confidence gating
  -- (DECISIONS #11) reads from here
  segments_json  TEXT,
  created_at_ms  INTEGER NOT NULL
);
CREATE INDEX idx_transcripts_recording ON transcripts(recording_id);

CREATE TABLE polishes (
  id             TEXT PRIMARY KEY,
  transcript_id  TEXT NOT NULL REFERENCES transcripts(id) ON DELETE CASCADE,
  prompt_version TEXT NOT NULL,
  model          TEXT NOT NULL,
  text           TEXT NOT NULL,
  -- user's manual edits; ground truth for future prompt evals
  edited_text    TEXT,
  latency_ms     INTEGER,
  created_at_ms  INTEGER NOT NULL
);
CREATE INDEX idx_polishes_transcript ON polishes(transcript_id);

CREATE TABLE action_outputs (
  id             TEXT PRIMARY KEY,
  transcript_id  TEXT NOT NULL REFERENCES transcripts(id) ON DELETE CASCADE,
  action         TEXT NOT NULL CHECK (action IN
                   ('summary','key_points','action_items','title','email_draft')),
  model          TEXT NOT NULL,
  -- 1 when produced via the explicit BYOK cloud lane (text-only)
  is_cloud       INTEGER NOT NULL DEFAULT 0,
  text           TEXT NOT NULL,
  created_at_ms  INTEGER NOT NULL
);
CREATE INDEX idx_actions_transcript ON action_outputs(transcript_id);

CREATE TABLE dictionary_entries (
  id            TEXT PRIMARY KEY,
  account_id    TEXT NOT NULL REFERENCES accounts(id),
  phrase        TEXT NOT NULL,
  created_at_ms INTEGER NOT NULL,
  UNIQUE(account_id, phrase)
);

CREATE TABLE app_profiles (
  id         TEXT PRIMARY KEY,
  account_id TEXT NOT NULL REFERENCES accounts(id),
  bundle_id  TEXT NOT NULL,
  tone       TEXT NOT NULL,
  note       TEXT,
  UNIQUE(account_id, bundle_id)
);

CREATE TABLE settings (
  account_id TEXT NOT NULL REFERENCES accounts(id),
  key        TEXT NOT NULL,
  value      TEXT NOT NULL,
  PRIMARY KEY (account_id, key)
);
"#;

pub fn migrate(conn: &mut Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version >= CURRENT_VERSION {
        return Ok(());
    }
    let tx = conn.transaction()?;
    if version < 1 {
        tx.execute_batch(V1)?;
    }
    if version < 2 {
        // Review-window edits persist on the transcript itself (VERIFY §4);
        // also future eval ground truth alongside polish edits.
        tx.execute_batch("ALTER TABLE transcripts ADD COLUMN edited_text TEXT;")?;
    }
    if version < 3 {
        // Deterministic-gate verdict persists with the polish so the review
        // UI can badge held-back text (a gate-failed polish must never look
        // like the blessed primary).
        tx.execute_batch("ALTER TABLE polishes ADD COLUMN gate_issues TEXT;")?;
    }
    if version < 4 {
        // Learned corrections: mis-heard phrase → what the speaker meant,
        // mined from the user's own review-window edits. `status` decides
        // whether a rule may auto-apply; single ambiguous tokens never do
        // (a bare "Cody"→"Codie" rule would corrupt every legitimate "Cody").
        tx.execute_batch(
            r#"
CREATE TABLE corrections (
  id            TEXT PRIMARY KEY,
  account_id    TEXT NOT NULL REFERENCES accounts(id),
  heard         TEXT NOT NULL,   -- normalized, lowercase, as mis-transcribed
  meant         TEXT NOT NULL,   -- canonical replacement, user's casing
  hits          INTEGER NOT NULL DEFAULT 1,
  status        TEXT NOT NULL DEFAULT 'suggested'
                  CHECK (status IN ('suggested','approved','rejected')),
  created_at_ms INTEGER NOT NULL,
  updated_at_ms INTEGER NOT NULL,
  UNIQUE(account_id, heard, meant)
);
CREATE INDEX idx_corrections_account ON corrections(account_id, status, hits DESC);
"#,
        )?;
    }
    tx.pragma_update(None, "user_version", CURRENT_VERSION)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::Store;

    #[test]
    fn migrate_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ov.db");
        drop(Store::open(&path).unwrap());
        // Re-opening re-runs migrate against an up-to-date db: must be a no-op.
        let store = Store::open(&path).unwrap();
        let v: i64 = store
            .conn()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, super::CURRENT_VERSION);
    }
}
