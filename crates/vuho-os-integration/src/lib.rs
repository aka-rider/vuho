//! OS integration: paste into the focused app, keyboard-language detection,
//! and the trigger that starts/stops dictation.
//!
//! One compile-time fork (ADR-024): the `language` module's mapping and cache and
//! [`OsError`] are shared; everything that talks to the OS lives in the
//! `macos` module (`NSPasteboard`, `CGEvent`, TIS, `CGEventTap`,
//! Accessibility/Input Monitoring) or the `linux` module (wl-clipboard-rs +
//! a Wayland virtual keyboard, Sway IPC, the `vuho --toggle` socket). Neither OS has stubs for
//! the other's items.

mod language;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

pub use language::{cached_input_language, map_bcp47_to_whisper, mapped_languages};
#[cfg(target_os = "linux")]
pub use linux::{
    inject_text, install_language_watcher, send_toggle, toggle_socket_dir, ToggleInstance,
    ToggleServer,
};
#[cfg(target_os = "macos")]
pub use macos::{
    accessibility_trusted, inject_text, input_monitoring_access, input_monitoring_trusted,
    install_language_watcher, prompt_accessibility_trust, request_input_monitoring_access,
    HotkeyConfig, HotkeyListener, InputMonitoringAccess, LanguageDetector,
};

/// Error type for OS integration operations.
#[derive(thiserror::Error, Debug)]
pub enum OsError {
    /// Writing to the system clipboard failed; carries the OS's reason.
    #[error("clipboard write failed: {0}")]
    ClipboardWrite(String),
    /// Synthesizing the paste keystroke failed (`CGEvent` on macOS; on
    /// Linux, reading the focused window over Sway IPC or tapping the chord
    /// on a Wayland virtual keyboard); the text is already on the
    /// clipboard. Carries the reason.
    #[error("text injection failed: {0}")]
    InjectionFailed(String),
    /// Reading the active TIS keyboard input source failed.
    #[cfg(target_os = "macos")]
    #[error("language detection failed")]
    LanguageDetection,
    /// Creating or enabling the global hotkey `CGEventTap` failed.
    #[cfg(target_os = "macos")]
    #[error("hotkey registration failed")]
    Hotkey,
    /// [`HotkeyListener::start`] was called on a listener that is already
    /// running. Call [`HotkeyListener::stop`] first — a second, unguarded
    /// `start()` would leak the first tap thread unstoppably (its
    /// `stopped` handle would be overwritten, so `stop()` could never
    /// signal it again).
    #[cfg(target_os = "macos")]
    #[error("hotkey listener is already running; call stop() first")]
    HotkeyAlreadyRunning,
    /// macOS Secure Input was active, so the ⌘V keystroke could not be
    /// delivered — the text is still on the clipboard for a manual paste.
    #[cfg(target_os = "macos")]
    #[error("secure input active; text left on clipboard")]
    SecureInputActive,
    /// `$XDG_RUNTIME_DIR` is unset, empty or not absolute, so there is no
    /// per-user directory for the toggle socket.
    #[cfg(target_os = "linux")]
    #[error("XDG_RUNTIME_DIR is unset, empty or not an absolute path")]
    RuntimeDirUnset,
    /// Another Vuho instance holds the single-instance lock.
    #[cfg(target_os = "linux")]
    #[error("another Vuho instance is already running (lock held on {0})")]
    AlreadyRunning(std::path::PathBuf),
    /// `vuho --toggle` found no running instance to deliver the toggle to.
    #[cfg(target_os = "linux")]
    #[error("no running Vuho instance is listening on {0}")]
    NotRunning(std::path::PathBuf),
    /// The running instance answered the toggle request with an error.
    #[cfg(target_os = "linux")]
    #[error("the running Vuho instance rejected the request: {0}")]
    ToggleRejected(String),
    /// The toggle server stopped answering because nothing receives
    /// dictation commands any more.
    #[cfg(target_os = "linux")]
    #[error("the dictation command channel closed; vuho --toggle no longer works")]
    ToggleCommandsClosed,
    /// An I/O operation on the toggle socket or its lock file failed.
    #[cfg(target_os = "linux")]
    #[error("toggle socket: {context}: {source}")]
    ToggleIo {
        /// What was being done, including the path involved.
        context: String,
        /// The underlying I/O error.
        #[source]
        source: std::io::Error,
    },
}
