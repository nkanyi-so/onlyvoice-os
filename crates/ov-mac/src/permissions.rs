//! Permission and secure-input checks, via the raw C APIs (no wrappers worth
//! their dependency weight).

use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::CFString;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: core_foundation::dictionary::CFDictionaryRef)
        -> bool;
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn IsSecureEventInputEnabled() -> bool;
}

/// Has the user granted us the Accessibility permission (required for
/// synthesizing keystrokes / paste)?
pub fn accessibility_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Check, and if missing, ask macOS to show the grant prompt.
pub fn prompt_accessibility() -> bool {
    let key = CFString::from_static_string("AXTrustedCheckOptionPrompt");
    let value = CFBoolean::true_value();
    let options =
        CFDictionary::from_CFType_pairs(&[(key.as_CFType(), value.as_CFType())]);
    unsafe { AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef()) }
}

/// True when a password field (or anything else holding secure event input)
/// is active. Never type or paste into these — the caller should leave the
/// text on the clipboard and say so.
pub fn secure_input_active() -> bool {
    unsafe { IsSecureEventInputEnabled() }
}
