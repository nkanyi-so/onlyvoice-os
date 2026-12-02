//! OnlyVoice local store.
//!
//! Account-scoped SQLite (DECISIONS #4, #19): every data row belongs to an
//! account, every query filters by account, and cross-account access is a
//! tested invariant, not a convention. Identity private keys never enter the
//! database — they live behind [`keystore::KeyStore`] (macOS Keychain in the
//! app, memory in tests); only public keys are stored here.
//!
//! The database indexes what the filesystem owns: audio chunk files remain
//! canonical for a session (ov-audio's manifest), and rows here point at
//! them. Deleting a recording row cascades to transcripts/polishes/actions;
//! audio deletion is a separate, explicit act (retention).

pub mod accounts;
pub mod corrections;
pub mod data;
pub mod keystore;
pub mod schema;

use std::path::Path;

use rusqlite::Connection;

pub use accounts::{Account, PasswordCheck};
pub use corrections::{Correction, CorrectionStatus};
pub use data::{ActionOutput, Polish, Recording, RecordingStatus, Transcript};
pub use keystore::{KeyStore, MemoryKeyStore};

#[derive(thiserror::Error, Debug)]
pub enum StoreError {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("access denied: {0}")]
    AccessDenied(String),
    #[error("keystore error: {0}")]
    KeyStore(String),
    #[error("password error: {0}")]
    Password(String),
    #[error("invalid input: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, StoreError>;

pub struct Store {
    conn: Connection,
}

impl Store {
    /// Open (creating if needed) and migrate the database at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    /// In-memory store for tests.
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        // WAL for crash-safety + concurrent readers; NORMAL is durable enough
        // for an indexing DB (the audio itself has stronger guarantees at the
        // file layer, which is the actual source of truth).
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // Deleted transcripts are overwritten in the file, not just unlinked.
        conn.pragma_update(None, "secure_delete", "ON")?;
        let mut store = Self { conn };
        schema::migrate(&mut store.conn)?;
        Ok(store)
    }

    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Test support: raw row count for a fixed, known table name. Hidden from
    /// docs; never call with user input (the name is interpolated).
    #[doc(hidden)]
    pub fn count_rows_for_test(&self, table: &str) -> Result<i64> {
        const ALLOWED: [&str; 4] = ["recordings", "transcripts", "polishes", "action_outputs"];
        if !ALLOWED.contains(&table) {
            return Err(StoreError::Invalid(format!("table {table}")));
        }
        Ok(self
            .conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?)
    }

    pub fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            // A pre-1970 clock would silently timestamp rows in 1970 and
            // break retention math — fail loudly instead.
            .expect("system clock is before the unix epoch")
            .as_millis() as u64
    }
}
