//! The Linux half of the crate's one OS fork (ADR-024; `main.rs` imports it
//! as `platform`): the wlr layer-shell panel surface ([`surface`]), the
//! `StatusNotifierItem` tray (`tray`), the `vuho --toggle` command line and
//! socket server, and the entry point. `crate::macos` exports the same seam.
//!
//! Sway is the target compositor. Two things the macOS build has are
//! deliberately absent:
//! - **Permissions.** Linux has no TCC: the microphone either opens or
//!   capture fails at session start (`vuho-audio`), and there is no grant
//!   to ask for, so [`Permission`] has no variants.
//! - **Key bindings.** The panel's layer surface takes no keyboard input at
//!   all (`KeyboardInteractivity::None`, so dictation's paste always lands
//!   in the focused app), so GPUI key bindings could never fire; macOS's
//!   ⌘⌥⇧Q / ⌘, / Esc have no Linux counterpart. Quit, Open Vuho and the
//!   dictation toggle live in the tray menu, the panel's "✕" closes it, and
//!   the dictation key is a Sway `bindsym … exec vuho --toggle`.

pub(crate) mod surface;

#[cfg(not(feature = "demo"))]
mod app;
#[cfg(not(feature = "demo"))]
mod tray;

use vuho_domain::ErrorKind;

#[cfg(not(feature = "demo"))]
pub(crate) use app::{configured_trigger, prepare_dictation};
#[cfg(not(feature = "demo"))]
pub(crate) use tray::{install as install_tray, sync as sync_tray};

/// The GPUI application: gpui's own default, windowed on the session's
/// Wayland display (Linux has no activation policy to set).
pub(crate) fn application() -> gpui::Application {
    gpui_platform::application()
}

/// The Linux entry point (demo build): GPUI straight away.
#[cfg(feature = "demo")]
pub(crate) fn main() {
    crate::run_app(crate::run_demo);
}

/// The Linux entry point (production): the command line first (`vuho
/// --toggle` never starts GPUI), then the single-instance claim, then GPUI.
#[cfg(not(feature = "demo"))]
pub(crate) fn main() {
    app::main();
}

/// The OS permissions Vuho needs on Linux: none (see the module doc), so no
/// value of this type can exist.
#[cfg(not(feature = "demo"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Permission {}

/// The grant state of a [`Permission`]: as empty as `Permission` itself.
#[cfg(not(feature = "demo"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {}

/// The preflight check: every missing permission — none, since there are no
/// permissions (the macOS check reads TCC; see `crate::macos::permission`).
#[cfg(not(feature = "demo"))]
pub(crate) fn missing_permissions() -> Vec<(Permission, Access)> {
    Vec::new()
}

/// The dictation trigger [`crate::app_status::HotkeyState`] carries on
/// Linux: whatever key the user bound to `vuho --toggle` in their Sway
/// config. Vuho cannot see that binding (Wayland has no global-hotkey
/// protocol), so it names the command instead of a key.
#[cfg(not(feature = "demo"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Trigger {
    /// The key bound to `exec vuho --toggle`.
    #[default]
    ToggleCommand,
}

#[cfg(not(feature = "demo"))]
impl Trigger {
    /// How the headline names the trigger ("Press {label} to dictate").
    pub(crate) fn label(self) -> &'static str {
        match self {
            Trigger::ToggleCommand => "your vuho --toggle key",
        }
    }
}

/// Raise the native alert a pipeline error of this kind calls for: none on
/// Linux. `MicPermissionDenied` is a macOS TCC outcome the Linux engine
/// never reports, and every error already shows in the overlay's own error
/// line.
pub(crate) fn alert_for_error(kind: &ErrorKind) {
    match kind {
        ErrorKind::MicPermissionDenied | ErrorKind::Other => {}
    }
}
