//! Where identity private keys live. Not the database — ever (DECISIONS #19).
//!
//! The app uses [`KeychainKeyStore`] (macOS Keychain via Security.framework);
//! tests use [`MemoryKeyStore`]. The store crate generates keypairs but only
//! persists the public half itself.

use crate::{Result, StoreError};

pub trait KeyStore {
    fn store_private_key(&self, account_id: &str, key: &[u8]) -> Result<()>;
    fn load_private_key(&self, account_id: &str) -> Result<Option<Vec<u8>>>;
    fn delete_private_key(&self, account_id: &str) -> Result<()>;
}

/// Test-only keystore. Keys held in process memory.
#[derive(Default)]
pub struct MemoryKeyStore {
    keys: std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>,
}

impl KeyStore for MemoryKeyStore {
    fn store_private_key(&self, account_id: &str, key: &[u8]) -> Result<()> {
        self.keys
            .lock()
            .unwrap()
            .insert(account_id.to_string(), key.to_vec());
        Ok(())
    }

    fn load_private_key(&self, account_id: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.keys.lock().unwrap().get(account_id).cloned())
    }

    fn delete_private_key(&self, account_id: &str) -> Result<()> {
        self.keys.lock().unwrap().remove(account_id);
        Ok(())
    }
}

/// macOS Keychain-backed keystore (generic passwords under the OnlyVoice
/// service). The Keychain item is created per account id; deleting an
/// account deletes its key.
#[cfg(target_os = "macos")]
pub struct KeychainKeyStore {
    service: String,
}

#[cfg(target_os = "macos")]
impl KeychainKeyStore {
    pub fn new() -> Self {
        Self {
            service: "com.onlyvoice.identity".to_string(),
        }
    }
}

#[cfg(target_os = "macos")]
impl Default for KeychainKeyStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_os = "macos")]
impl KeyStore for KeychainKeyStore {
    fn store_private_key(&self, account_id: &str, key: &[u8]) -> Result<()> {
        security_framework::passwords::set_generic_password(&self.service, account_id, key)
            .map_err(|e| StoreError::KeyStore(e.to_string()))
    }

    fn load_private_key(&self, account_id: &str) -> Result<Option<Vec<u8>>> {
        match security_framework::passwords::get_generic_password(&self.service, account_id) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.code() == security_framework_item_not_found() => Ok(None),
            Err(e) => Err(StoreError::KeyStore(e.to_string())),
        }
    }

    fn delete_private_key(&self, account_id: &str) -> Result<()> {
        match security_framework::passwords::delete_generic_password(&self.service, account_id) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == security_framework_item_not_found() => Ok(()),
            Err(e) => Err(StoreError::KeyStore(e.to_string())),
        }
    }
}

/// errSecItemNotFound
#[cfg(target_os = "macos")]
fn security_framework_item_not_found() -> i32 {
    -25300
}
