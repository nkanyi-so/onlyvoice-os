//! Account-scoped data access. Every read/write takes the acting account id
//! and refuses to touch rows owned by anyone else — ownership is checked in
//! SQL (joins), not in caller discipline.

use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use crate::{Result, Store, StoreError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingStatus {
    Recording,
    Recovering,
    Transcribing,
    Done,
    Failed,
}

impl RecordingStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::Recovering => "recovering",
            Self::Transcribing => "transcribing",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "recording" => Self::Recording,
            "recovering" => Self::Recovering,
            "transcribing" => Self::Transcribing,
            "done" => Self::Done,
            "failed" => Self::Failed,
            other => return Err(StoreError::Invalid(format!("status {other}"))),
        })
    }
}

#[derive(Debug, Clone)]
pub struct Recording {
    pub id: String,
    pub account_id: String,
    pub title: Option<String>,
    pub started_at_ms: u64,
    pub stopped_at_ms: Option<u64>,
    pub duration_secs: f64,
    pub status: RecordingStatus,
    pub session_dir: String,
    pub source_device: Option<String>,
    pub faulted: bool,
    pub audio_deleted_at_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct Transcript {
    pub id: String,
    pub recording_id: String,
    pub engine: String,
    pub text: String,
    /// The user's manual edit from the review window; canonical for display
    /// when present. `text` always keeps the engine's original output.
    pub edited_text: Option<String>,
    pub segments_json: Option<String>,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone)]
pub struct Polish {
    pub id: String,
    pub transcript_id: String,
    pub prompt_version: String,
    pub model: String,
    pub text: String,
    pub edited_text: Option<String>,
    /// Deterministic-gate findings (comma-separated), None/empty = clean.
    pub gate_issues: Option<String>,
    pub latency_ms: Option<u64>,
    pub created_at_ms: u64,
}

fn row_to_recording(r: &rusqlite::Row<'_>) -> rusqlite::Result<Recording> {
    Ok(Recording {
        id: r.get(0)?,
        account_id: r.get(1)?,
        title: r.get(2)?,
        started_at_ms: r.get::<_, i64>(3)? as u64,
        stopped_at_ms: r.get::<_, Option<i64>>(4)?.map(|v| v as u64),
        duration_secs: r.get(5)?,
        status: RecordingStatus::parse(&r.get::<_, String>(6)?)
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        session_dir: r.get(7)?,
        source_device: r.get(8)?,
        faulted: r.get(9)?,
        audio_deleted_at_ms: r.get::<_, Option<i64>>(10)?.map(|v| v as u64),
    })
}

const RECORDING_COLS: &str = "id, account_id, title, started_at_ms, stopped_at_ms, duration_secs, \
                              status, session_dir, source_device, faulted, audio_deleted_at_ms";

impl Store {
    // ── recordings ─────────────────────────────────────────────────────────

    /// Register a new recording session (called at capture start).
    pub fn insert_recording(
        &self,
        recording_id: &str,
        account_id: &str,
        session_dir: &str,
        started_at_ms: u64,
        source_device: Option<&str>,
    ) -> Result<()> {
        self.conn().execute(
            &format!(
                "INSERT INTO recordings ({RECORDING_COLS})
                 VALUES (?1, ?2, NULL, ?3, NULL, 0, 'recording', ?4, ?5, 0, NULL)"
            ),
            params![
                recording_id,
                account_id,
                started_at_ms,
                session_dir,
                source_device
            ],
        )?;
        Ok(())
    }

    /// Update after capture finishes (clean stop or fault).
    pub fn finish_recording(
        &self,
        account_id: &str,
        recording_id: &str,
        stopped_at_ms: u64,
        duration_secs: f64,
        faulted: bool,
        status: RecordingStatus,
    ) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE recordings
             SET stopped_at_ms = ?3, duration_secs = ?4, faulted = ?5, status = ?6
             WHERE id = ?2 AND account_id = ?1",
            params![
                account_id,
                recording_id,
                stopped_at_ms,
                duration_secs,
                faulted,
                status.as_str()
            ],
        )?;
        scoped_hit(n, recording_id)
    }

    pub fn set_recording_status(
        &self,
        account_id: &str,
        recording_id: &str,
        status: RecordingStatus,
    ) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE recordings SET status = ?3 WHERE id = ?2 AND account_id = ?1",
            params![account_id, recording_id, status.as_str()],
        )?;
        scoped_hit(n, recording_id)
    }

    pub fn set_recording_title(
        &self,
        account_id: &str,
        recording_id: &str,
        title: &str,
    ) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE recordings SET title = ?3 WHERE id = ?2 AND account_id = ?1",
            params![account_id, recording_id, title],
        )?;
        scoped_hit(n, recording_id)
    }

    pub fn get_recording(&self, account_id: &str, recording_id: &str) -> Result<Recording> {
        self.conn()
            .query_row(
                &format!(
                    "SELECT {RECORDING_COLS} FROM recordings
                     WHERE id = ?2 AND account_id = ?1"
                ),
                params![account_id, recording_id],
                row_to_recording,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("recording {recording_id}")))
    }

    /// Newest-first listing; `search` matches title, transcript and polish
    /// text (LIKE for v1; FTS5 is a two-way door for later).
    pub fn list_recordings(
        &self,
        account_id: &str,
        limit: u32,
        search: Option<&str>,
    ) -> Result<Vec<Recording>> {
        let mut out = Vec::new();
        match search {
            None => {
                let mut stmt = self.conn().prepare(&format!(
                    "SELECT {RECORDING_COLS} FROM recordings
                     WHERE account_id = ?1 ORDER BY started_at_ms DESC LIMIT ?2"
                ))?;
                let rows = stmt.query_map(params![account_id, limit], row_to_recording)?;
                for r in rows {
                    out.push(r?);
                }
            }
            Some(q) => {
                // Escape the escape char FIRST, or a user's backslash merges
                // with the following wildcard escape and corrupts the match.
                let like = format!(
                    "%{}%",
                    q.replace('\\', "\\\\")
                        .replace('%', "\\%")
                        .replace('_', "\\_")
                );
                let mut stmt = self.conn().prepare(&format!(
                    "SELECT DISTINCT {cols} FROM recordings rec
                     LEFT JOIN transcripts t ON t.recording_id = rec.id
                     LEFT JOIN polishes p ON p.transcript_id = t.id
                     WHERE rec.account_id = ?1 AND (
                       rec.title LIKE ?2 ESCAPE '\\'
                       OR t.text LIKE ?2 ESCAPE '\\'
                       OR p.text LIKE ?2 ESCAPE '\\'
                     )
                     ORDER BY rec.started_at_ms DESC LIMIT ?3",
                    cols = RECORDING_COLS
                        .split(", ")
                        .map(|c| format!("rec.{c}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ))?;
                let rows = stmt.query_map(params![account_id, like, limit], row_to_recording)?;
                for r in rows {
                    out.push(r?);
                }
            }
        }
        Ok(out)
    }

    /// When every recording of the account started, newest first, with its
    /// id. Small enough to read whole: the window uses it to list the days
    /// there are takes for without loading the takes themselves.
    pub fn recording_times(&self, account_id: &str) -> Result<Vec<(String, u64)>> {
        let mut stmt = self.conn().prepare(
            "SELECT id, started_at_ms FROM recordings
             WHERE account_id = ?1 ORDER BY started_at_ms DESC",
        )?;
        let rows = stmt.query_map(params![account_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// The opening characters of a recording's latest transcript, and the
    /// engine that made it: what a list row shows. Reads only that much, not
    /// the whole transcript. `None` when there is no transcript, or the
    /// recording is not this account's.
    pub fn transcript_head(
        &self,
        account_id: &str,
        recording_id: &str,
        chars: u32,
    ) -> Result<Option<(String, String)>> {
        let mut stmt = self.conn().prepare(
            "SELECT substr(t.text, 1, ?3), t.engine FROM transcripts t
             JOIN recordings rec ON rec.id = t.recording_id
             WHERE t.recording_id = ?2 AND rec.account_id = ?1
             ORDER BY t.created_at_ms DESC, t.rowid DESC LIMIT 1",
        )?;
        let mut rows = stmt.query_map(params![account_id, recording_id, chars], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        Ok(rows.next().transpose()?)
    }

    /// Delete a recording row (cascades to transcripts/polishes/actions).
    /// Audio files are the caller's responsibility — the store never touches
    /// the filesystem.
    pub fn delete_recording(&self, account_id: &str, recording_id: &str) -> Result<()> {
        let n = self.conn().execute(
            "DELETE FROM recordings WHERE id = ?2 AND account_id = ?1",
            params![account_id, recording_id],
        )?;
        scoped_hit(n, recording_id)
    }

    /// Recordings that still need a transcription pass: non-terminal status
    /// and no transcript row yet. Launch-time reconciliation processes these
    /// so a crash, quit, or slow engine load can never orphan a recording.
    pub fn recordings_needing_transcription(&self, account_id: &str) -> Result<Vec<Recording>> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {RECORDING_COLS} FROM recordings
             WHERE account_id = ?1
               AND status IN ('recovering', 'transcribing', 'failed')
               AND id NOT IN (SELECT recording_id FROM transcripts)
             ORDER BY started_at_ms ASC"
        ))?;
        let rows = stmt.query_map(params![account_id], row_to_recording)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Rows still marked `recording`. While the app runs that is the live
    /// take; at launch nothing is live, so any such row was left behind by a
    /// crash between the recorder finishing and the row being updated.
    pub fn recordings_still_marked_recording(&self, account_id: &str) -> Result<Vec<Recording>> {
        let mut stmt = self.conn().prepare(&format!(
            "SELECT {RECORDING_COLS} FROM recordings
             WHERE account_id = ?1 AND status = 'recording'
             ORDER BY started_at_ms ASC"
        ))?;
        let rows = stmt.query_map(params![account_id], row_to_recording)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Recordings whose audio has outlived the retention window and can be
    /// deleted from disk (text is kept). Returns (recording_id, session_dir).
    ///
    /// A recording qualifies only if a transcript is stored for it: audio is
    /// never deleted for a recording whose words exist nowhere else
    /// (DECISIONS #5).
    pub fn recordings_with_expired_audio(
        &self,
        account_id: &str,
        now_ms: u64,
        retention_days: u32,
    ) -> Result<Vec<(String, String)>> {
        let cutoff = now_ms.saturating_sub(retention_days as u64 * 24 * 60 * 60 * 1000);
        let mut stmt = self.conn().prepare(
            "SELECT id, session_dir FROM recordings
             WHERE account_id = ?1 AND status = 'done'
               AND audio_deleted_at_ms IS NULL
               AND stopped_at_ms IS NOT NULL AND stopped_at_ms < ?2
               AND id IN (SELECT recording_id FROM transcripts)",
        )?;
        let rows = stmt.query_map(params![account_id, cutoff as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn mark_audio_deleted(&self, account_id: &str, recording_id: &str) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE recordings SET audio_deleted_at_ms = ?3
             WHERE id = ?2 AND account_id = ?1",
            params![account_id, recording_id, Self::now_ms() as i64],
        )?;
        scoped_hit(n, recording_id)
    }

    // ── transcripts / polishes / actions ───────────────────────────────────

    pub fn insert_transcript(
        &self,
        account_id: &str,
        recording_id: &str,
        engine: &str,
        text: &str,
        segments_json: Option<&str>,
    ) -> Result<Transcript> {
        // Ownership check: the recording must belong to the acting account.
        self.get_recording(account_id, recording_id)?;
        let t = Transcript {
            id: Uuid::now_v7().to_string(),
            recording_id: recording_id.to_string(),
            engine: engine.to_string(),
            text: text.to_string(),
            edited_text: None,
            segments_json: segments_json.map(str::to_string),
            created_at_ms: Self::now_ms(),
        };
        self.conn().execute(
            "INSERT INTO transcripts (id, recording_id, engine, text, segments_json, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                t.id,
                t.recording_id,
                t.engine,
                t.text,
                t.segments_json,
                t.created_at_ms as i64
            ],
        )?;
        Ok(t)
    }

    /// Current text of a transcript (original, plus any saved edit).
    pub fn transcript_texts(
        &self,
        account_id: &str,
        transcript_id: &str,
    ) -> Result<(String, Option<String>)> {
        self.conn()
            .query_row(
                "SELECT t.text, t.edited_text FROM transcripts t
                 JOIN recordings rec ON rec.id = t.recording_id
                 WHERE t.id = ?2 AND rec.account_id = ?1",
                params![account_id, transcript_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("transcript {transcript_id}")))
    }

    /// Current text of a polish (original, plus any saved edit).
    pub fn polish_texts(
        &self,
        account_id: &str,
        polish_id: &str,
    ) -> Result<(String, Option<String>)> {
        self.conn()
            .query_row(
                "SELECT p.text, p.edited_text FROM polishes p
                 JOIN transcripts t ON t.id = p.transcript_id
                 JOIN recordings rec ON rec.id = t.recording_id
                 WHERE p.id = ?2 AND rec.account_id = ?1",
                params![account_id, polish_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("polish {polish_id}")))
    }

    /// Every stored edit pair, for one-time backfill mining.
    pub fn all_edit_pairs(&self, account_id: &str) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        for sql in [
            "SELECT t.text, t.edited_text FROM transcripts t
             JOIN recordings rec ON rec.id = t.recording_id
             WHERE rec.account_id = ?1 AND t.edited_text IS NOT NULL AND t.edited_text <> ''",
            "SELECT p.text, p.edited_text FROM polishes p
             JOIN transcripts t ON t.id = p.transcript_id
             JOIN recordings rec ON rec.id = t.recording_id
             WHERE rec.account_id = ?1 AND p.edited_text IS NOT NULL AND p.edited_text <> ''",
        ] {
            let mut stmt = self.conn().prepare(sql)?;
            let rows = stmt.query_map(params![account_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    /// Persist the user's review-window edit (VERIFY §4: edits survive
    /// relaunch). Ownership enforced via the recordings join.
    pub fn save_transcript_edit(
        &self,
        account_id: &str,
        transcript_id: &str,
        edited_text: &str,
    ) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE transcripts SET edited_text = ?3
             WHERE id = ?2 AND recording_id IN (
               SELECT id FROM recordings WHERE account_id = ?1
             )",
            params![account_id, transcript_id, edited_text],
        )?;
        scoped_hit(n, transcript_id)
    }

    pub fn transcripts_for(&self, account_id: &str, recording_id: &str) -> Result<Vec<Transcript>> {
        self.get_recording(account_id, recording_id)?;
        let mut stmt = self.conn().prepare(
            "SELECT id, recording_id, engine, text, edited_text, segments_json, created_at_ms
             FROM transcripts WHERE recording_id = ?1 ORDER BY created_at_ms ASC, rowid ASC",
        )?;
        let rows = stmt.query_map(params![recording_id], |r| {
            Ok(Transcript {
                id: r.get(0)?,
                recording_id: r.get(1)?,
                engine: r.get(2)?,
                text: r.get(3)?,
                edited_text: r.get(4)?,
                segments_json: r.get(5)?,
                created_at_ms: r.get::<_, i64>(6)? as u64,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_polish(
        &self,
        account_id: &str,
        transcript_id: &str,
        prompt_version: &str,
        model: &str,
        text: &str,
        gate_issues: Option<&str>,
        latency_ms: Option<u64>,
    ) -> Result<Polish> {
        self.assert_transcript_owner(account_id, transcript_id)?;
        let p = Polish {
            id: Uuid::now_v7().to_string(),
            transcript_id: transcript_id.to_string(),
            prompt_version: prompt_version.to_string(),
            model: model.to_string(),
            text: text.to_string(),
            edited_text: None,
            gate_issues: gate_issues.map(str::to_string),
            latency_ms,
            created_at_ms: Self::now_ms(),
        };
        self.conn().execute(
            "INSERT INTO polishes
               (id, transcript_id, prompt_version, model, text, edited_text, gate_issues, latency_ms, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, ?8)",
            params![
                p.id,
                p.transcript_id,
                p.prompt_version,
                p.model,
                p.text,
                p.gate_issues,
                p.latency_ms.map(|v| v as i64),
                p.created_at_ms as i64
            ],
        )?;
        Ok(p)
    }

    pub fn polishes_for(&self, account_id: &str, transcript_id: &str) -> Result<Vec<Polish>> {
        self.assert_transcript_owner(account_id, transcript_id)?;
        let mut stmt = self.conn().prepare(
            "SELECT id, transcript_id, prompt_version, model, text, edited_text, gate_issues, latency_ms, created_at_ms
             FROM polishes WHERE transcript_id = ?1 ORDER BY created_at_ms ASC",
        )?;
        let rows = stmt.query_map(params![transcript_id], |r| {
            Ok(Polish {
                id: r.get(0)?,
                transcript_id: r.get(1)?,
                prompt_version: r.get(2)?,
                model: r.get(3)?,
                text: r.get(4)?,
                edited_text: r.get(5)?,
                gate_issues: r.get(6)?,
                latency_ms: r.get::<_, Option<i64>>(7)?.map(|v| v as u64),
                created_at_ms: r.get::<_, i64>(8)? as u64,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Save the user's manual edit of a polish (future eval ground truth).
    pub fn save_polish_edit(
        &self,
        account_id: &str,
        polish_id: &str,
        edited_text: &str,
    ) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE polishes SET edited_text = ?3
             WHERE id = ?2 AND transcript_id IN (
               SELECT t.id FROM transcripts t
               JOIN recordings rec ON rec.id = t.recording_id
               WHERE rec.account_id = ?1
             )",
            params![account_id, polish_id, edited_text],
        )?;
        scoped_hit(n, polish_id)
    }

    fn assert_transcript_owner(&self, account_id: &str, transcript_id: &str) -> Result<()> {
        let owned: Option<String> = self
            .conn()
            .query_row(
                "SELECT t.id FROM transcripts t
                 JOIN recordings rec ON rec.id = t.recording_id
                 WHERE t.id = ?2 AND rec.account_id = ?1",
                params![account_id, transcript_id],
                |r| r.get(0),
            )
            .optional()?;
        owned
            .map(|_| ())
            .ok_or_else(|| StoreError::AccessDenied(format!("transcript {transcript_id}")))
    }

    // ── dictionary / settings ───────────────────────────────

    pub fn add_dictionary_entry(&self, account_id: &str, phrase: &str) -> Result<()> {
        let phrase = phrase.trim();
        if phrase.is_empty() {
            return Err(StoreError::Invalid("empty phrase".into()));
        }
        self.conn().execute(
            "INSERT OR IGNORE INTO dictionary_entries (id, account_id, phrase, created_at_ms)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                Uuid::now_v7().to_string(),
                account_id,
                phrase,
                Self::now_ms() as i64
            ],
        )?;
        Ok(())
    }

    pub fn dictionary(&self, account_id: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn().prepare(
            "SELECT phrase FROM dictionary_entries WHERE account_id = ?1 ORDER BY phrase",
        )?;
        let rows = stmt.query_map(params![account_id], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn remove_dictionary_entry(&self, account_id: &str, phrase: &str) -> Result<()> {
        self.conn().execute(
            "DELETE FROM dictionary_entries WHERE account_id = ?1 AND phrase = ?2",
            params![account_id, phrase],
        )?;
        Ok(())
    }

    pub fn set_setting(&self, account_id: &str, key: &str, value: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO settings (account_id, key, value) VALUES (?1, ?2, ?3)
             ON CONFLICT(account_id, key) DO UPDATE SET value = excluded.value",
            params![account_id, key, value],
        )?;
        Ok(())
    }

    pub fn get_setting(&self, account_id: &str, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT value FROM settings WHERE account_id = ?1 AND key = ?2",
                params![account_id, key],
                |r| r.get(0),
            )
            .optional()?)
    }
}

pub(crate) fn scoped_hit(n: usize, id: &str) -> Result<()> {
    if n == 0 {
        return Err(StoreError::NotFound(format!(
            "{id}: no row owned by this account"
        )));
    }
    Ok(())
}
