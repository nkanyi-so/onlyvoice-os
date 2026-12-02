//! The local account (DECISIONS #19): one row in SQLite, no auth server.
//!
//! Every data row carries an `account_id` and every query filters by it.
//! The app creates a single default account on first launch and uses it for
//! everything. There is no password, no keypair and nothing in the Keychain:
//! creating the account is a plain insert that cannot fail for reasons
//! outside the database.
//!
//! The `accounts` table still has the `password_hash` and `public_key`
//! columns from the first schema, so no migration is needed. New rows leave
//! the first NULL and store an empty blob in the second; nothing reads
//! either.

use rusqlite::params;
use uuid::Uuid;

use crate::{Result, Store, StoreError};

#[derive(Debug, Clone)]
pub struct Account {
    pub id: String,
    pub display_name: String,
    pub created_at_ms: u64,
}

impl Store {
    pub fn create_account(&self, display_name: &str) -> Result<Account> {
        if display_name.trim().is_empty() {
            return Err(StoreError::Invalid("display name must not be empty".into()));
        }
        let id = Uuid::now_v7().to_string();
        let created_at_ms = Self::now_ms();
        self.conn().execute(
            "INSERT INTO accounts (id, display_name, created_at_ms, password_hash, public_key)
             VALUES (?1, ?2, ?3, NULL, x'')",
            params![id, display_name.trim(), created_at_ms],
        )?;
        Ok(Account {
            id,
            display_name: display_name.trim().to_string(),
            created_at_ms,
        })
    }

    /// The account everything belongs to. Created on first launch.
    pub fn ensure_default_account(&self) -> Result<Account> {
        if let Some(first) = self.list_accounts()?.into_iter().next() {
            return Ok(first);
        }
        self.create_account("Me")
    }

    pub fn list_accounts(&self) -> Result<Vec<Account>> {
        let mut stmt = self.conn().prepare(
            "SELECT id, display_name, created_at_ms FROM accounts ORDER BY created_at_ms ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Account {
                id: r.get(0)?,
                display_name: r.get(1)?,
                created_at_ms: r.get::<_, i64>(2)? as u64,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn get_account(&self, account_id: &str) -> Result<Account> {
        self.conn()
            .query_row(
                "SELECT id, display_name, created_at_ms FROM accounts WHERE id = ?1",
                params![account_id],
                |r| {
                    Ok(Account {
                        id: r.get(0)?,
                        display_name: r.get(1)?,
                        created_at_ms: r.get::<_, i64>(2)? as u64,
                    })
                },
            )
            .map_err(|_| StoreError::NotFound(format!("account {account_id}")))
    }
}

#[cfg(test)]
mod tests {
    use crate::Store;

    #[test]
    fn default_account_is_created_once() {
        let store = Store::open_in_memory().unwrap();
        let a = store.ensure_default_account().unwrap();
        let b = store.ensure_default_account().unwrap();
        assert_eq!(a.id, b.id);
        assert_eq!(store.list_accounts().unwrap().len(), 1);
    }

    /// The account written by earlier versions (with a real public key and
    /// possibly a password hash) must keep working, untouched, with no
    /// migration.
    #[test]
    fn an_account_from_an_earlier_version_is_still_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ov.db");
        {
            let store = Store::open(&path).unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO accounts (id, display_name, created_at_ms, password_hash, public_key)
                     VALUES ('old-account', 'Me', 1, 'hash', x'0102030405')",
                    [],
                )
                .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let account = store.ensure_default_account().unwrap();
        assert_eq!(account.id, "old-account");
        assert_eq!(store.list_accounts().unwrap().len(), 1);
        let key_len: i64 = store
            .conn()
            .query_row("SELECT length(public_key) FROM accounts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(key_len, 5, "the old row is left exactly as it was");
    }
}
