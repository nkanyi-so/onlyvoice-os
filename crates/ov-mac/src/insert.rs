//! Text insertion at the cursor of the frontmost app.
//!
//! Primary: clipboard paste with byte-faithful restore — the workhorse that
//! handles long text in every app. Fallback: CGEvent unicode typing, which
//! posts the characters themselves (layout-independent, no keycode maps).
//! Both require the Accessibility permission; secure input refuses both.

use std::thread::sleep;
use std::time::Duration;

use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSString;

use crate::permissions::{accessibility_trusted, secure_input_active};
use crate::{MacError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertMethod {
    PasteRestore,
    UnicodeTyping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InsertOutcome {
    pub method: InsertMethod,
    pub clipboard_restored: bool,
}

const V_KEYCODE: u16 = 9; // kVK_ANSI_V — only used with Cmd for paste
/// How long the target app gets to consume the paste before we restore the
/// old clipboard contents.
const PASTE_SETTLE: Duration = Duration::from_millis(300);
/// CGEventKeyboardSetUnicodeString caps around 20 UTF-16 units per event.
const TYPE_CHUNK_UTF16: usize = 18;

/// Deliberately put text on the clipboard (no paste, no restore) — the
/// fallback delivery when insertion is refused or inappropriate.
pub fn set_clipboard(text: &str) {
    let pb = NSPasteboard::generalPasteboard();
    unsafe {
        pb.clearContents();
        pb.setString_forType(&NSString::from_str(text), NSPasteboardTypeString);
    }
}

/// Insert `text` at the cursor of the frontmost app.
pub fn insert_text(text: &str, method: InsertMethod) -> Result<InsertOutcome> {
    if secure_input_active() {
        return Err(MacError::SecureInput);
    }
    if !accessibility_trusted() {
        return Err(MacError::NotTrusted);
    }
    match method {
        InsertMethod::PasteRestore => paste_with_restore(text),
        InsertMethod::UnicodeTyping => type_unicode(text),
    }
}

fn paste_with_restore(text: &str) -> Result<InsertOutcome> {
    let pb = NSPasteboard::generalPasteboard();
    // Save what the user had (string flavor; the overwhelmingly common case.
    // Rich flavors of the previous item are sacrificed for the paste — the
    // same trade VoiceInk/Handy make).
    let saved: Option<String> =
        unsafe { pb.stringForType(NSPasteboardTypeString) }.map(|s| s.to_string());

    unsafe {
        pb.clearContents();
        pb.setString_forType(&NSString::from_str(text), NSPasteboardTypeString);
    }

    if let Err(e) = synthesize_cmd_v() {
        // Never leave the transcript squatting on the user's clipboard after
        // a failed paste — restore before surfacing the error.
        unsafe {
            pb.clearContents();
            if let Some(s) = &saved {
                pb.setString_forType(&NSString::from_str(s), NSPasteboardTypeString);
            }
        }
        return Err(e);
    }
    sleep(PASTE_SETTLE);

    // Restore. If there was nothing before, clear our text out again so the
    // dictation doesn't linger on the clipboard.
    let restored = unsafe {
        pb.clearContents();
        match &saved {
            Some(s) => pb.setString_forType(&NSString::from_str(s), NSPasteboardTypeString),
            None => true,
        }
    };
    Ok(InsertOutcome {
        method: InsertMethod::PasteRestore,
        clipboard_restored: restored,
    })
}

fn synthesize_cmd_v() -> Result<()> {
    let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
        .map_err(|_| MacError::Insert("event source".into()))?;
    let down = CGEvent::new_keyboard_event(source.clone(), V_KEYCODE, true)
        .map_err(|_| MacError::Insert("cmd+v down".into()))?;
    down.set_flags(CGEventFlags::CGEventFlagCommand);
    let up = CGEvent::new_keyboard_event(source, V_KEYCODE, false)
        .map_err(|_| MacError::Insert("cmd+v up".into()))?;
    up.set_flags(CGEventFlags::CGEventFlagCommand);
    down.post(CGEventTapLocation::HID);
    sleep(Duration::from_millis(20));
    up.post(CGEventTapLocation::HID);
    Ok(())
}

/// Type the text directly as unicode events — no clipboard involved, works
/// on any layout, slower for long text (used as fallback / for short text).
fn type_unicode(text: &str) -> Result<InsertOutcome> {
    let source = CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
        .map_err(|_| MacError::Insert("event source".into()))?;
    let utf16: Vec<u16> = text.encode_utf16().collect();
    for chunk in utf16.chunks(TYPE_CHUNK_UTF16) {
        let down = CGEvent::new_keyboard_event(source.clone(), 0, true)
            .map_err(|_| MacError::Insert("type down".into()))?;
        down.set_string_from_utf16_unchecked(chunk);
        down.post(CGEventTapLocation::HID);
        let up = CGEvent::new_keyboard_event(source.clone(), 0, false)
            .map_err(|_| MacError::Insert("type up".into()))?;
        up.post(CGEventTapLocation::HID);
        sleep(Duration::from_millis(8));
    }
    Ok(InsertOutcome {
        method: InsertMethod::UnicodeTyping,
        clipboard_restored: true, // clipboard untouched
    })
}
