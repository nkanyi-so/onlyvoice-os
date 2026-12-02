//! Text insertion at the cursor of the frontmost app.
//!
//! Primary: clipboard paste, then the clipboard is put back exactly as it
//! was — every item and every type on it, not just plain text. Fallback:
//! CGEvent unicode typing, which posts the characters themselves
//! (layout-independent, no keycode maps). Both require the Accessibility
//! permission; secure input refuses both.
//!
//! The decisions (what to save, when to restore, when to leave the clipboard
//! alone) are in [`paste_then_restore`], which works on the [`Clipboard`]
//! trait and is unit-tested with a fake. Only the thin `SystemClipboard`
//! and the key events touch macOS.

use std::thread::sleep;
use std::time::Duration;

use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSData, NSString};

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
    /// True when the clipboard holds what it held before the insert. False
    /// when something else changed the clipboard while the paste settled,
    /// in which case it was left alone.
    pub clipboard_restored: bool,
}

const V_KEYCODE: u16 = 9; // kVK_ANSI_V — only used with Cmd for paste
/// How long the target app gets to consume the paste before we restore the
/// old clipboard contents.
const PASTE_SETTLE: Duration = Duration::from_millis(300);
/// CGEventKeyboardSetUnicodeString caps around 20 UTF-16 units per event.
const TYPE_CHUNK_UTF16: usize = 18;

/// The plain-text type (`NSPasteboardTypeString`).
pub const TYPE_PLAIN_TEXT: &str = "public.utf8-plain-text";
/// The nspasteboard.org marker for content that is only passing through.
/// Clipboard managers that follow the convention do not record such items,
/// so dictations pasted this way stay out of clipboard history.
pub const TYPE_TRANSIENT: &str = "org.nspasteboard.TransientType";

/// One clipboard item: every type it offers, with the bytes for each.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClipboardItem {
    pub types: Vec<(String, Vec<u8>)>,
}

/// The few clipboard operations insertion needs.
pub trait Clipboard {
    /// Everything on the clipboard, in order.
    fn snapshot(&self) -> Vec<ClipboardItem>;
    /// Replace the clipboard with `items` (empty clears it). False when the
    /// system refused the write.
    fn replace(&self, items: &[ClipboardItem]) -> bool;
    /// A counter that moves every time anyone changes the clipboard.
    fn change_count(&self) -> i64;
}

/// The item a dictation is pasted from: the text, marked transient.
pub fn dictation_item(text: &str) -> ClipboardItem {
    ClipboardItem {
        types: vec![
            (TYPE_PLAIN_TEXT.to_string(), text.as_bytes().to_vec()),
            (TYPE_TRANSIENT.to_string(), Vec::new()),
        ],
    }
}

/// Put `text` on the clipboard, run `paste`, wait, then put back what was
/// there. Returns whether the old contents are back.
///
/// - A failed paste restores at once, so the dictation never lingers.
/// - If the clipboard changed while the paste settled (the user copied
///   something, or another app wrote to it), it is left alone: overwriting
///   a newer copy with an older one would lose the user's data.
pub fn paste_then_restore(
    clipboard: &dyn Clipboard,
    text: &str,
    paste: impl FnOnce() -> Result<()>,
    settle: impl FnOnce(),
) -> Result<bool> {
    let saved = clipboard.snapshot();
    if !clipboard.replace(&[dictation_item(text)]) {
        return Err(MacError::Insert("could not write to the clipboard".into()));
    }
    let ours = clipboard.change_count();
    if let Err(e) = paste() {
        clipboard.replace(&saved);
        return Err(e);
    }
    settle();
    if clipboard.change_count() != ours {
        return Ok(false);
    }
    Ok(clipboard.replace(&saved))
}

/// Split text for typing: at most `max_units` UTF-16 units per piece, and
/// never between the two halves of a surrogate pair (an emoji typed as two
/// events arrives as two broken characters).
pub fn typing_chunks(text: &str, max_units: usize) -> Vec<Vec<u16>> {
    let max_units = max_units.max(2);
    let mut chunks = Vec::new();
    let mut current: Vec<u16> = Vec::with_capacity(max_units);
    let mut buf = [0u16; 2];
    for ch in text.chars() {
        let units = ch.encode_utf16(&mut buf);
        if current.len() + units.len() > max_units {
            chunks.push(std::mem::take(&mut current));
        }
        current.extend_from_slice(units);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// A real macOS pasteboard: the general one in the app, a private one in
/// tests.
struct SystemClipboard(objc2::rc::Retained<NSPasteboard>);

impl SystemClipboard {
    fn general() -> Self {
        Self(NSPasteboard::generalPasteboard())
    }
}

impl Clipboard for SystemClipboard {
    fn snapshot(&self) -> Vec<ClipboardItem> {
        let pb = &self.0;
        let Some(items) = pb.pasteboardItems() else {
            return Vec::new();
        };
        items
            .iter()
            .map(|item| ClipboardItem {
                types: item
                    .types()
                    .iter()
                    .filter_map(|ty| {
                        let data = item.dataForType(&ty)?;
                        Some((ty.to_string(), data.to_vec()))
                    })
                    .collect(),
            })
            .filter(|item| !item.types.is_empty())
            .collect()
    }

    fn replace(&self, items: &[ClipboardItem]) -> bool {
        let pb = &self.0;
        pb.clearContents();
        if items.is_empty() {
            return true;
        }
        let objects: Vec<_> = items
            .iter()
            .map(|item| {
                let pb_item = NSPasteboardItem::new();
                for (ty, bytes) in &item.types {
                    pb_item.setData_forType(&NSData::with_bytes(bytes), &NSString::from_str(ty));
                }
                ProtocolObject::<dyn NSPasteboardWriting>::from_retained(pb_item)
            })
            .collect();
        pb.writeObjects(&NSArray::from_retained_slice(&objects))
    }

    fn change_count(&self) -> i64 {
        self.0.changeCount() as i64
    }
}

/// Deliberately put text on the clipboard (no paste, no restore) — the
/// fallback delivery when insertion is refused or inappropriate. Not marked
/// transient: here the clipboard is where the user is told to find the text.
pub fn set_clipboard(text: &str) {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    pb.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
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
        InsertMethod::PasteRestore => {
            let restored =
                paste_then_restore(&SystemClipboard::general(), text, synthesize_cmd_v, || {
                sleep(PASTE_SETTLE)
            })?;
            Ok(InsertOutcome {
                method: InsertMethod::PasteRestore,
                clipboard_restored: restored,
            })
        }
        InsertMethod::UnicodeTyping => type_unicode(text),
    }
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
    for chunk in typing_chunks(text, TYPE_CHUNK_UTF16) {
        let down = CGEvent::new_keyboard_event(source.clone(), 0, true)
            .map_err(|_| MacError::Insert("type down".into()))?;
        down.set_string_from_utf16_unchecked(&chunk);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// An in-memory clipboard that counts changes like the real one.
    #[derive(Default)]
    struct FakeClipboard {
        items: RefCell<Vec<ClipboardItem>>,
        changes: Cell<i64>,
        refuse_writes: Cell<bool>,
    }

    impl FakeClipboard {
        fn holding(items: Vec<ClipboardItem>) -> Self {
            let c = Self::default();
            *c.items.borrow_mut() = items;
            c
        }
        /// Someone else (the user, another app) writes to the clipboard.
        fn outside_copy(&self, text: &str) {
            *self.items.borrow_mut() = vec![text_item(text)];
            self.changes.set(self.changes.get() + 1);
        }
    }

    impl Clipboard for FakeClipboard {
        fn snapshot(&self) -> Vec<ClipboardItem> {
            self.items.borrow().clone()
        }
        fn replace(&self, items: &[ClipboardItem]) -> bool {
            if self.refuse_writes.get() {
                return false;
            }
            *self.items.borrow_mut() = items.to_vec();
            self.changes.set(self.changes.get() + 1);
            true
        }
        fn change_count(&self) -> i64 {
            self.changes.get()
        }
    }

    fn text_item(text: &str) -> ClipboardItem {
        ClipboardItem {
            types: vec![(TYPE_PLAIN_TEXT.into(), text.as_bytes().to_vec())],
        }
    }

    /// A copied image with a text fallback, plus a second item: the shape
    /// the old plain-text-only restore destroyed.
    fn rich_clipboard() -> Vec<ClipboardItem> {
        vec![
            ClipboardItem {
                types: vec![
                    ("public.png".into(), vec![0x89, b'P', b'N', b'G', 0, 1, 2, 255]),
                    ("public.html".into(), b"<img src=x>".to_vec()),
                    (TYPE_PLAIN_TEXT.into(), b"an image".to_vec()),
                ],
            },
            ClipboardItem {
                types: vec![("public.file-url".into(), b"file:///tmp/report.pdf".to_vec())],
            },
        ]
    }

    #[test]
    fn every_item_and_type_is_restored_byte_for_byte() {
        let before = rich_clipboard();
        let clipboard = FakeClipboard::holding(before.clone());
        let restored = paste_then_restore(&clipboard, "dictated", || Ok(()), || {}).unwrap();
        assert!(restored);
        assert_eq!(clipboard.snapshot(), before);
    }

    #[test]
    fn the_target_app_sees_the_dictation_marked_transient() {
        let clipboard = FakeClipboard::holding(rich_clipboard());
        let seen = RefCell::new(Vec::new());
        paste_then_restore(
            &clipboard,
            "dictated text",
            || {
                *seen.borrow_mut() = clipboard.snapshot();
                Ok(())
            },
            || {},
        )
        .unwrap();
        let seen = seen.into_inner();
        assert_eq!(seen.len(), 1, "only the dictation is on the clipboard at paste time");
        let types: Vec<&str> = seen[0].types.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(types, vec![TYPE_PLAIN_TEXT, TYPE_TRANSIENT]);
        assert_eq!(seen[0].types[0].1, b"dictated text");
    }

    #[test]
    fn an_empty_clipboard_is_empty_again_afterwards() {
        let clipboard = FakeClipboard::default();
        assert!(paste_then_restore(&clipboard, "dictated", || Ok(()), || {}).unwrap());
        assert!(clipboard.snapshot().is_empty(), "the dictation must not linger");
    }

    #[test]
    fn a_failed_paste_restores_before_reporting_the_error() {
        let before = rich_clipboard();
        let clipboard = FakeClipboard::holding(before.clone());
        let settled = Cell::new(false);
        let result = paste_then_restore(
            &clipboard,
            "dictated",
            || Err(MacError::Insert("no event source".into())),
            || settled.set(true),
        );
        assert!(matches!(result, Err(MacError::Insert(_))));
        assert!(!settled.get(), "no waiting after a paste that never happened");
        assert_eq!(clipboard.snapshot(), before);
    }

    #[test]
    fn a_copy_made_while_the_paste_settles_is_not_overwritten() {
        let clipboard = FakeClipboard::holding(rich_clipboard());
        let restored = paste_then_restore(
            &clipboard,
            "dictated",
            || Ok(()),
            || clipboard.outside_copy("copied by the user meanwhile"),
        )
        .unwrap();
        assert!(!restored);
        assert_eq!(clipboard.snapshot(), vec![text_item("copied by the user meanwhile")]);
    }

    #[test]
    fn a_clipboard_that_refuses_the_write_never_pastes() {
        let before = rich_clipboard();
        let clipboard = FakeClipboard::holding(before.clone());
        clipboard.refuse_writes.set(true);
        let pasted = Cell::new(false);
        let result = paste_then_restore(
            &clipboard,
            "dictated",
            || {
                pasted.set(true);
                Ok(())
            },
            || {},
        );
        assert!(result.is_err());
        assert!(!pasted.get(), "pasting now would paste the user's old clipboard");
        assert_eq!(clipboard.snapshot(), before);
    }

    /// The same contract against AppKit itself, on a private pasteboard so
    /// the user's clipboard is never touched.
    #[test]
    fn a_real_pasteboard_round_trips_every_item_and_type() {
        let clipboard = SystemClipboard(NSPasteboard::pasteboardWithUniqueName());
        let before = rich_clipboard();
        assert!(clipboard.replace(&before));
        assert_eq!(clipboard.snapshot(), before);

        let seen = RefCell::new(Vec::new());
        let restored = paste_then_restore(
            &clipboard,
            "dictated",
            || {
                *seen.borrow_mut() = clipboard.snapshot();
                Ok(())
            },
            || {},
        )
        .unwrap();
        assert!(restored);
        assert_eq!(seen.into_inner(), vec![dictation_item("dictated")]);
        assert_eq!(clipboard.snapshot(), before);
        clipboard.0.clearContents();
    }

    #[test]
    fn typing_chunks_rejoin_to_the_original_text() {
        let text = "Plain words, café, 日本語, and an emoji 🎙️ in the middle of a long sentence.";
        let chunks = typing_chunks(text, TYPE_CHUNK_UTF16);
        assert!(chunks.iter().all(|c| !c.is_empty() && c.len() <= TYPE_CHUNK_UTF16));
        let joined: Vec<u16> = chunks.concat();
        assert_eq!(String::from_utf16(&joined).unwrap(), text);
    }

    #[test]
    fn typing_chunks_never_split_a_surrogate_pair() {
        // 17 single units, then a character that needs two: a plain
        // 18-unit split would cut it in half.
        let text = format!("{}🎙", "a".repeat(17));
        let chunks = typing_chunks(&text, TYPE_CHUNK_UTF16);
        for chunk in &chunks {
            assert!(
                String::from_utf16(chunk).is_ok(),
                "a chunk ends or starts inside a surrogate pair"
            );
        }
        assert_eq!(chunks.len(), 2);
        assert!(typing_chunks("", TYPE_CHUNK_UTF16).is_empty());
    }
}
