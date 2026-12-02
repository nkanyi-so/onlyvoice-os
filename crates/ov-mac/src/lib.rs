//! macOS integration for OnlyVoice: putting text where the cursor is, knowing
//! which app is focused, respecting secure input, and noticing sleep.
//!
//! Insertion follows DECISIONS #12: clipboard paste with a full restore
//! (every item and type, and the dictation marked transient) primary,
//! CGEvent unicode typing as fallback (layout-independent — it posts the
//! text itself, not keycodes). Secure-input contexts (password fields) are
//! detected and refused before anything is attempted; the caller falls back
//! to leaving text on the clipboard. Inserted text is never logged
//! (DECISIONS #9).

pub mod frontmost;
pub mod insert;
pub mod keychain;
pub mod permissions;
pub mod sleep;

pub use frontmost::{activate_app, frontmost_app, FrontmostApp};
pub use insert::{
    insert_text, paste_then_restore, set_clipboard, typing_chunks, Clipboard, ClipboardAfter,
    ClipboardItem, InsertMethod, InsertOutcome,
};
pub use keychain::{Keychain, MemorySecrets, SecretStore};
pub use permissions::{accessibility_trusted, prompt_accessibility, secure_input_active};
pub use sleep::SleepObserver;

#[derive(thiserror::Error, Debug)]
pub enum MacError {
    #[error("insertion failed: {0}")]
    Insert(String),
    #[error("secure input is active — refusing to type into a protected field")]
    SecureInput,
    #[error("accessibility permission not granted")]
    NotTrusted,
    /// The Keychain refused or failed; the number is the OSStatus. The
    /// secret itself is never part of an error.
    #[error("the Keychain returned error {0}")]
    Keychain(i32),
}

pub type Result<T> = std::result::Result<T, MacError>;
