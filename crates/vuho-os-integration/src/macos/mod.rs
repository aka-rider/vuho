//! macOS: clipboard, ⌘V injection, TIS language detection, `CGEventTap`
//! hotkeys and the Accessibility / Input Monitoring permission checks.
//!
//! Native macOS APIs via the `objc2` family (`NSPasteboard`, `CGEvent`, TIS,
//! Security.framework). No Swift FFI, no `arboard` dependency.

// sys must come first — the other modules depend on it.
mod sys;

mod clipboard;
mod hotkey;
mod inject;
mod language;

pub use hotkey::{HotkeyConfig, HotkeyListener};
pub use inject::inject_text;
pub use language::{install_language_watcher, LanguageDetector};

/// Trigger the native macOS Accessibility permission prompt and add this process
/// to the Accessibility list (ADR-012). Returns whether access is currently
/// granted. The process must be **relaunched** after granting before the
/// `CapsLock` hotkey's event tap can bind.
#[must_use]
pub fn prompt_accessibility_trust() -> bool {
    sys::prompt_accessibility_trust()
}

/// Query whether the current process has Accessibility permission, without
/// prompting (ADR-016 preflight permission gate).
#[must_use]
pub fn accessibility_trusted() -> bool {
    sys::is_accessibility_trusted()
}

/// Query whether the current process has Input Monitoring permission,
/// without prompting (ADR-016 preflight permission gate).
#[must_use]
pub fn input_monitoring_trusted() -> bool {
    sys::is_input_monitoring_trusted()
}

/// The tri-state result of an Input Monitoring access check — re-exported so
/// callers outside this crate (the permission gate) can distinguish "never
/// asked" (promptable) from an explicit denial, which
/// [`input_monitoring_trusted`]'s collapsed bool cannot express.
pub use sys::InputMonitoringAccess;

/// Query the current process's Input Monitoring access as the tri-state
/// `IOHIDCheckAccess` actually reports it, without prompting (ADR-016
/// preflight permission gate's denied-state handling).
#[must_use]
pub fn input_monitoring_access() -> InputMonitoringAccess {
    sys::input_monitoring_access()
}

/// Trigger the native Input Monitoring permission prompt. Fire-and-forget —
/// does not wait for the user's answer (ADR-016 preflight permission gate).
pub fn request_input_monitoring_access() {
    sys::request_input_monitoring_access();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_listener_starts_and_stops() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut listener = HotkeyListener::new();
        // May fail if Accessibility is not granted (CI).
        let _ = listener.start(&tx, HotkeyConfig::default());
        listener.stop();
    }
}
