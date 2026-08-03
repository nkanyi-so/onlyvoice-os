//! Which app owns the keyboard right now — the key input to per-app tone
//! presets and to "Insert into Slack" labels. Detection is entirely local
//! (NSWorkspace); nothing is captured beyond bundle id + display name.

use objc2_app_kit::NSWorkspace;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontmostApp {
    pub bundle_id: String,
    pub name: String,
}

pub fn frontmost_app() -> Option<FrontmostApp> {
    let ws = NSWorkspace::sharedWorkspace();
    let app = ws.frontmostApplication()?;
    let bundle_id = app.bundleIdentifier()
        .map(|s| s.to_string())
        .unwrap_or_default();
    let name = app.localizedName()
        .map(|s| s.to_string())
        .unwrap_or_default();
    Some(FrontmostApp { bundle_id, name })
}

/// Bring an app to the foreground (used by the review window's "Insert into X"
/// so the text lands where the user was dictating). Returns false if the app
/// is no longer running.
pub fn activate_app(bundle_id: &str) -> bool {
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
    use objc2_foundation::NSString;
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(
        &NSString::from_str(bundle_id),
    );
    if let Some(app) = apps.iter().next() {
        app.activateWithOptions(NSApplicationActivationOptions::empty())
    } else {
        false
    }
}
