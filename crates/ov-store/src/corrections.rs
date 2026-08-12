//! Learned corrections: the app's memory of words it mis-hears.
//!
//! Every review-window edit is mined for short substitutions
//! ("mixed panel" → "Mixpanel"). Approved rules are applied to future
//! transcripts by `ov-asr`'s vocabulary pass, and every canonical term also
//! becomes a dictionary entry so the ASR/polish layers get it as a hint.

use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

use crate::{Result, Store, StoreError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorrectionStatus {
    /// Mined but not yet acted on — never applied automatically.
    Suggested,
    /// User approved: the vocabulary pass may apply it.
    Approved,
    /// User dismissed: never suggested again.
    Rejected,
}

impl CorrectionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Suggested => "suggested",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "suggested" => Self::Suggested,
            "approved" => Self::Approved,
            "rejected" => Self::Rejected,
            other => return Err(StoreError::Invalid(format!("status {other}"))),
        })
    }
}

#[derive(Debug, Clone)]
pub struct Correction {
    pub id: String,
    pub heard: String,
    pub meant: String,
    pub hits: u32,
    pub status: CorrectionStatus,
}

impl Store {
    /// Record a mined correction, or bump its hit count if already known.
    /// Returns the current hit count. Rejected rules stay rejected.
    pub fn upsert_correction(&self, account_id: &str, heard: &str, meant: &str) -> Result<u32> {
        let heard = heard.trim().to_lowercase();
        let meant = meant.trim();
        if heard.is_empty() || meant.is_empty() || heard == meant.to_lowercase() {
            return Err(StoreError::Invalid("empty or no-op correction".into()));
        }
        let now = Self::now_ms() as i64;
        self.conn().execute(
            "INSERT INTO corrections (id, account_id, heard, meant, hits, status, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, 1, 'suggested', ?5, ?5)
             ON CONFLICT(account_id, heard, meant) DO UPDATE SET
               hits = hits + 1, updated_at_ms = ?5",
            params![Uuid::now_v7().to_string(), account_id, heard, meant, now],
        )?;
        Ok(self
            .conn()
            .query_row(
                "SELECT hits FROM corrections WHERE account_id = ?1 AND heard = ?2 AND meant = ?3",
                params![account_id, heard, meant],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .unwrap_or(1) as u32)
    }

    /// Corrections for this account, most-corrected first.
    pub fn list_corrections(
        &self,
        account_id: &str,
        status: Option<CorrectionStatus>,
    ) -> Result<Vec<Correction>> {
        let mut out = Vec::new();
        let sql = "SELECT id, heard, meant, hits, status FROM corrections
                   WHERE account_id = ?1 AND (?2 IS NULL OR status = ?2)
                   ORDER BY hits DESC, updated_at_ms DESC";
        let mut stmt = self.conn().prepare(sql)?;
        let rows = stmt.query_map(params![account_id, status.map(|s| s.as_str())], |r| {
            Ok(Correction {
                id: r.get(0)?,
                heard: r.get(1)?,
                meant: r.get(2)?,
                hits: r.get::<_, i64>(3)? as u32,
                status: CorrectionStatus::parse(&r.get::<_, String>(4)?)
                    .map_err(|_| rusqlite::Error::InvalidQuery)?,
            })
        })?;
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn set_correction_status(
        &self,
        account_id: &str,
        id: &str,
        status: CorrectionStatus,
    ) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE corrections SET status = ?3, updated_at_ms = ?4
             WHERE id = ?2 AND account_id = ?1",
            params![account_id, id, status.as_str(), Self::now_ms() as i64],
        )?;
        crate::data::scoped_hit(n, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MemoryKeyStore, Store};

    fn store_with_account() -> (Store, String) {
        let store = Store::open_in_memory().unwrap();
        let a = store.create_account("Me", &MemoryKeyStore::default()).unwrap();
        (store, a.id)
    }

    #[test]
    fn upsert_counts_repeat_corrections() {
        let (store, acc) = store_with_account();
        assert_eq!(store.upsert_correction(&acc, "mixed panel", "Mixpanel").unwrap(), 1);
        assert_eq!(store.upsert_correction(&acc, "Mixed Panel", "Mixpanel").unwrap(), 2);
        let all = store.list_corrections(&acc, None).unwrap();
        assert_eq!(all.len(), 1, "case-insensitive on the heard side");
        assert_eq!(all[0].hits, 2);
        assert_eq!(all[0].status, CorrectionStatus::Suggested);
    }

    #[test]
    fn no_op_corrections_are_refused() {
        let (store, acc) = store_with_account();
        assert!(store.upsert_correction(&acc, "claude", "Claude").is_err());
        assert!(store.upsert_correction(&acc, "", "x").is_err());
    }

    #[test]
    fn status_filters_and_scoping() {
        let (store, acc) = store_with_account();
        let other = store
            .create_account("Other", &MemoryKeyStore::default())
            .unwrap()
            .id;
        store.upsert_correction(&acc, "mixed panel", "Mixpanel").unwrap();
        store.upsert_correction(&acc, "track arrows", "tracker rows").unwrap();
        let id = store.list_corrections(&acc, None).unwrap()[0].id.clone();
        store
            .set_correction_status(&acc, &id, CorrectionStatus::Approved)
            .unwrap();
        assert_eq!(
            store.list_corrections(&acc, Some(CorrectionStatus::Approved)).unwrap().len(),
            1
        );
        assert_eq!(
            store.list_corrections(&acc, Some(CorrectionStatus::Suggested)).unwrap().len(),
            1
        );
        // Another account sees none of it, and cannot flip status.
        assert!(store.list_corrections(&other, None).unwrap().is_empty());
        assert!(store
            .set_correction_status(&other, &id, CorrectionStatus::Rejected)
            .is_err());
    }
}
