//! The one secret the app keeps: the API key for the Rewrite level.
//!
//! It lives in the macOS login Keychain as a generic password, never in a
//! file, the database or a log. Nothing reads it at launch: the Keychain is
//! asked the first time a Rewrite is wanted, so recording, transcription
//! and the local polish never depend on it.

use crate::{MacError, Result};

/// Where a secret is kept. The app uses [`Keychain`]; tests use
/// [`MemorySecrets`].
pub trait SecretStore: Send + Sync {
    /// The stored secret, or `None` when there is none.
    fn get(&self) -> Result<Option<String>>;
    fn set(&self, secret: &str) -> Result<()>;
    /// Removing a secret that is not there is not an error.
    fn delete(&self) -> Result<()>;
}

const SERVICE: &str = "com.onlyvoice.app";
const ACCOUNT: &str = "anthropic-api-key";
/// `errSecItemNotFound`.
const NOT_FOUND: i32 = -25300;

/// The login Keychain item `com.onlyvoice.app` / `anthropic-api-key`.
#[derive(Default)]
pub struct Keychain;

impl SecretStore for Keychain {
    fn get(&self) -> Result<Option<String>> {
        match security_framework::passwords::get_generic_password(SERVICE, ACCOUNT) {
            Ok(bytes) => Ok(String::from_utf8(bytes)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(MacError::Keychain(e.code())),
        }
    }

    fn set(&self, secret: &str) -> Result<()> {
        security_framework::passwords::set_generic_password(
            SERVICE,
            ACCOUNT,
            secret.trim().as_bytes(),
        )
        .map_err(|e| MacError::Keychain(e.code()))
    }

    fn delete(&self) -> Result<()> {
        match security_framework::passwords::delete_generic_password(SERVICE, ACCOUNT) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == NOT_FOUND => Ok(()),
            Err(e) => Err(MacError::Keychain(e.code())),
        }
    }
}

/// Keeps the secret in process memory. For tests.
#[derive(Default)]
pub struct MemorySecrets(std::sync::Mutex<Option<String>>);

impl SecretStore for MemorySecrets {
    fn get(&self) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }
    fn set(&self, secret: &str) -> Result<()> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(secret.trim().to_string());
        Ok(())
    }
    fn delete(&self) -> Result<()> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_secrets_round_trip() {
        let secrets = MemorySecrets::default();
        assert_eq!(secrets.get().unwrap(), None);
        secrets.set("  sk-test  ").unwrap();
        assert_eq!(secrets.get().unwrap().as_deref(), Some("sk-test"));
        secrets.delete().unwrap();
        secrets.delete().unwrap();
        assert_eq!(secrets.get().unwrap(), None);
    }
}
