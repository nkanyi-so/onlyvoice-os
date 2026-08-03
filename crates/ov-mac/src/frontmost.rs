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
