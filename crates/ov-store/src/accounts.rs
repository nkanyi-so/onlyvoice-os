//! Local accounts (DECISIONS #19): rows in SQLite, no auth server. Each
//! account owns an Ed25519 identity (public key here, private key in the
//! KeyStore) and an optional app-lock password (argon2id PHC hash).

use argon2::password_hash::{rand_core::OsRng as SaltRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use ed25519_dalek::SigningKey;
use rand_core::OsRng;
use rusqlite::params;
use uuid::Uuid;

use crate::keystore::KeyStore;
use crate::{Result, Store, StoreError};

#[derive(Debug, Clone)]
pub struct Account {
    pub id: String,
    pub display_name: String,
    pub created_at_ms: u64,
    pub has_password: bool,
    pub public_key: Vec<u8>,
}

/// Outcome of an app-lock check. Deliberately three-state: `NoPasswordSet`
/// means "there is no lock", which callers must never conflate with a
/// successful verification of a credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordCheck {
    /// App lock is disabled for this account — nothing was verified.
    NoPasswordSet,
    /// The supplied password matched the stored hash.
    Verified,
    /// The supplied password did not match.
    Rejected,
}

impl PasswordCheck {
    /// True when the account's UI may unlock (no lock, or correct password).
    pub fn unlocks(&self) -> bool {
        matches!(self, Self::NoPasswordSet | Self::Verified)
    }
}

impl Store {
    /// Create an account: generates its Ed25519 identity, hands the private
    /// key to the keystore, stores only the public key in the database.
    pub fn create_account(&self, display_name: &str, keystore: &dyn KeyStore) -> Result<Account> {
        if display_name.trim().is_empty() {
            return Err(StoreError::Invalid("display name must not be empty".into()));
        }
        let id = Uuid::now_v7().to_string();
        let signing = SigningKey::generate(&mut OsRng);
        let public_key = signing.verifying_key().to_bytes().to_vec();
        keystore.store_private_key(&id, signing.to_bytes().as_slice())?;
        let created_at_ms = Self::now_ms();
        self.conn().execute(
            "INSERT INTO accounts (id, display_name, created_at_ms, password_hash, public_key)
             VALUES (?1, ?2, ?3, NULL, ?4)",
            params![id, display_name.trim(), created_at_ms, public_key],
        )?;
        Ok(Account {
            id,
            display_name: display_name.trim().to_string(),
            created_at_ms,
            has_password: false,
            public_key,
        })
    }

    /// The account used when none has been explicitly chosen. Created on
    /// first launch; the login/switch UI only appears when a second account
    /// exists or a password is set (SPEC: Account entity).
    pub fn ensure_default_account(&self, keystore: &dyn KeyStore) -> Result<Account> {
        if let Some(first) = self.list_accounts()?.into_iter().next() {
            return Ok(first);
        }
        self.create_account("Me", keystore)
    }

    pub fn list_accounts(&self) -> Result<Vec<Account>> {
        let mut stmt = self.conn().prepare(
            "SELECT id, display_name, created_at_ms, password_hash IS NOT NULL, public_key
             FROM accounts ORDER BY created_at_ms ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Account {
                id: r.get(0)?,
                display_name: r.get(1)?,
                created_at_ms: r.get::<_, i64>(2)? as u64,
                has_password: r.get(3)?,
                public_key: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn get_account(&self, account_id: &str) -> Result<Account> {
        self.conn()
            .query_row(
                "SELECT id, display_name, created_at_ms, password_hash IS NOT NULL, public_key
                 FROM accounts WHERE id = ?1",
                params![account_id],
                |r| {
                    Ok(Account {
                        id: r.get(0)?,
                        display_name: r.get(1)?,
                        created_at_ms: r.get::<_, i64>(2)? as u64,
                        has_password: r.get(3)?,
                        public_key: r.get(4)?,
                    })
                },
            )
            .map_err(|_| StoreError::NotFound(format!("account {account_id}")))
    }

    /// Enable/replace the app-lock password (argon2id).
    pub fn set_account_password(&self, account_id: &str, password: &str) -> Result<()> {
        if password.len() < 4 {
            return Err(StoreError::Invalid("password too short".into()));
        }
        let salt = SaltString::generate(&mut SaltRng);
        let hash = Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map_err(|e| StoreError::Password(e.to_string()))?
            .to_string();
        let n = self.conn().execute(
            "UPDATE accounts SET password_hash = ?2 WHERE id = ?1",
            params![account_id, hash],
        )?;
        if n == 0 {
            return Err(StoreError::NotFound(format!("account {account_id}")));
        }
        Ok(())
    }

    /// Disable the app lock.
    pub fn clear_account_password(&self, account_id: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE accounts SET password_hash = NULL WHERE id = ?1",
            params![account_id],
        )?;
        Ok(())
    }

    /// Check the app-lock password. See [`PasswordCheck`] — `NoPasswordSet`
    /// is not a verification, it means there is no lock to open.
    pub fn verify_account_password(
        &self,
        account_id: &str,
        password: &str,
    ) -> Result<PasswordCheck> {
        let hash: Option<String> = self
            .conn()
            .query_row(
                "SELECT password_hash FROM accounts WHERE id = ?1",
                params![account_id],
                |r| r.get(0),
            )
            .map_err(|_| StoreError::NotFound(format!("account {account_id}")))?;
        match hash {
            None => Ok(PasswordCheck::NoPasswordSet),
            Some(h) => {
                let parsed =
                    PasswordHash::new(&h).map_err(|e| StoreError::Password(e.to_string()))?;
                Ok(
                    if Argon2::default()
                        .verify_password(password.as_bytes(), &parsed)
                        .is_ok()
                    {
                        PasswordCheck::Verified
                    } else {
                        PasswordCheck::Rejected
                    },
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::keystore::KeyStore;
    use crate::{MemoryKeyStore, Store};

    #[test]
    fn default_account_is_created_once() {
        let store = Store::open_in_memory().unwrap();
        let ks = MemoryKeyStore::default();
        let a = store.ensure_default_account(&ks).unwrap();
        let b = store.ensure_default_account(&ks).unwrap();
        assert_eq!(a.id, b.id);
        assert_eq!(store.list_accounts().unwrap().len(), 1);
    }

    #[test]
    fn password_set_verify_clear() {
        use super::PasswordCheck::*;
        let store = Store::open_in_memory().unwrap();
        let ks = MemoryKeyStore::default();
        let a = store.create_account("Nkanyiso", &ks).unwrap();
        // No password: explicitly distinguishable from a real verification.
        assert_eq!(
            store.verify_account_password(&a.id, "anything").unwrap(),
            NoPasswordSet
        );
        store.set_account_password(&a.id, "correct horse").unwrap();
        assert_eq!(
            store.verify_account_password(&a.id, "correct horse").unwrap(),
            Verified
        );
        assert_eq!(
            store.verify_account_password(&a.id, "wrong").unwrap(),
            Rejected
        );
        assert!(!Rejected.unlocks());
        assert!(Verified.unlocks());
        assert!(NoPasswordSet.unlocks());
        assert!(store.get_account(&a.id).unwrap().has_password);
        store.clear_account_password(&a.id).unwrap();
        assert_eq!(
            store.verify_account_password(&a.id, "anything").unwrap(),
            NoPasswordSet
        );
    }

    #[test]
    fn private_key_reaches_keystore_and_never_the_db_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ov.db");
        let ks = MemoryKeyStore::default();
        let account = {
            let store = Store::open(&path).unwrap();
            store.create_account("Key Test", &ks).unwrap()
        }; // store dropped: WAL checkpointed into the main db file
        let private = ks
            .load_private_key(&account.id)
            .unwrap()
            .expect("private key must be in the keystore");
        assert_eq!(private.len(), 32);
        assert_eq!(account.public_key.len(), 32);
        // VERIFY §5: the DB file must contain the public key, never the
        // private key.
        let db_bytes = std::fs::read(&path).unwrap();
        assert!(
            contains_slice(&db_bytes, &account.public_key),
            "public key should be stored in the db"
        );
        assert!(
            !contains_slice(&db_bytes, &private),
            "private key bytes must never appear in the db file"
        );
    }

    fn contains_slice(haystack: &[u8], needle: &[u8]) -> bool {
        haystack
            .windows(needle.len())
            .any(|w| w == needle)
    }
}
