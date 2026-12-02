//! Demo mode only: the app takes a picture of its own main window.
//!
//! The README's screenshots come from the running app, on sample data (see
//! `ONLYVOICE_DEMO_DIR` in `state.rs`). An app may draw its own window to a
//! file without the Screen Recording permission, so this asks WebKit for a
//! snapshot of the web view rather than asking the system for the screen.
//!
//! ```sh
//! ONLYVOICE_DEMO_DIR=/tmp/onlyvoice-demo ONLYVOICE_DEMO_SHOT=/tmp/main.png npm run tauri dev
//! ```
//!
//! Nothing here runs unless both variables are set.

use std::cell::Cell;
use std::path::PathBuf;
use std::time::Duration;

use block2::RcBlock;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use tauri::{AppHandle, Manager};

pub const SHOT_VAR: &str = "ONLYVOICE_DEMO_SHOT";
/// Optional: scroll the page down this many points before the picture. A
/// page taller than the screen is pictured in pieces and joined afterwards.
pub const SCROLL_VAR: &str = "ONLYVOICE_DEMO_SCROLL";

/// `NSBitmapImageFileTypePNG`.
const PNG: usize = 4;

/// If this is a demo run that asked for a picture: wait for the window to
/// draw, save the picture, and quit.
pub fn snapshot_then_quit_if_asked(app: &AppHandle) {
    if crate::state::demo_dir().is_none() {
        return;
    }
    let Some(path) = std::env::var_os(SHOT_VAR)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    else {
        return;
    };
    let app = app.clone();
    std::thread::spawn(move || {
        let Some(window) = app.get_webview_window("main") else {
            app.exit(1);
            return;
        };
        // Long enough for the page, its fonts and the first data to arrive.
        std::thread::sleep(Duration::from_secs(4));
        if let Some(down) = std::env::var(SCROLL_VAR)
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
        {
            // The list of takes if there is one, else the page, with room
            // below it so the last piece scrolls as far as the others.
            let _ = window.eval(format!(
                "const list = document.querySelector('.takes-list'); \
                 if (list) {{ list.scrollTo(0, {down}); }} else {{ \
                 document.body.style.paddingBottom = '3000px'; window.scrollTo(0, {down}); }}"
            ));
            // Time for the list to load more as its end comes into view.
            std::thread::sleep(Duration::from_millis(1500));
        }
        let quit = app.clone();
        let asked = window.with_webview(move |webview| {
            let done = Cell::new(Some((path, quit)));
            let on_image = RcBlock::new(move |image: *mut AnyObject, _error: *mut AnyObject| {
                let Some((path, quit)) = done.take() else {
                    return;
                };
                // SAFETY: WebKit hands over a valid NSImage or nil.
                let saved = unsafe { write_png(image, &path) };
                quit.exit(if saved { 0 } else { 1 });
            });
            // SAFETY: `inner()` is the WKWebView; a nil configuration means
            // "the whole visible view"; the block has the signature WebKit
            // documents for this call.
            unsafe {
                let view: *mut AnyObject = webview.inner().cast();
                let _: () = msg_send![
                    view,
                    takeSnapshotWithConfiguration: std::ptr::null::<AnyObject>(),
                    completionHandler: &*on_image,
                ];
            }
        });
        if asked.is_err() {
            app.exit(1);
        }
    });
}

/// NSImage → PNG file. False when anything along the way is nil.
unsafe fn write_png(image: *mut AnyObject, path: &std::path::Path) -> bool {
    if image.is_null() {
        return false;
    }
    let tiff: *mut AnyObject = msg_send![image, TIFFRepresentation];
    if tiff.is_null() {
        return false;
    }
    let rep: *mut AnyObject = msg_send![class!(NSBitmapImageRep), imageRepWithData: tiff];
    if rep.is_null() {
        return false;
    }
    let no_options: *mut AnyObject = msg_send![class!(NSDictionary), dictionary];
    let png: *mut AnyObject = msg_send![rep, representationUsingType: PNG, properties: no_options];
    if png.is_null() {
        return false;
    }
    let bytes: *const u8 = msg_send![png, bytes];
    let len: usize = msg_send![png, length];
    if bytes.is_null() || len == 0 {
        return false;
    }
    std::fs::write(path, std::slice::from_raw_parts(bytes, len)).is_ok()
}
