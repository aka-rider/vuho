//! Text injection on Sway: clipboard + a synthesized paste chord.
//!
//! The text goes on the clipboard (wl-clipboard-rs), then the paste chord
//! is tapped on an in-process Wayland virtual keyboard
//! ([`virtual_keyboard`]). Terminals bind paste to Ctrl+Shift+V (Ctrl+V is
//! a literal ^V there), everything else to Ctrl+V, so the chord follows the
//! focused window's identity from Sway IPC.
//!
//! The chord must be the one the app itself expects, because nothing
//! remaps it on the way: the virtual keyboard's events go from the
//! compositor straight to the app, past any evdev remapper. On a machine
//! where xremap turns a physical Super+V into Ctrl+V in apps and
//! Ctrl+Shift+V in terminals, Vuho's paste does not pass through xremap,
//! so [`TERMINALS`] must contain every `app_id` that xremap's terminal
//! matcher lists (the vekrona config: `com.mitchellh.ghostty`, `foot`,
//! `org.wezfurlong.wezterm`, `vekrona.agent`, `vekrona.perf`; xremap
//! matches Sway `app_id`s exactly).

use swayipc::Node;

use super::clipboard::copy_to_clipboard;
use super::sway;
use super::virtual_keyboard::{self, CONTROL, KEY_V, SHIFT};
use crate::OsError;

/// Window identities that paste with Ctrl+Shift+V: Wayland `app_id`s and
/// X11 `class`es, compared case-insensitively. Not listed on purpose:
/// xterm and urxvt, which bind neither chord to clipboard paste by default.
/// Keep it a superset of an evdev remapper's terminal list (module doc).
const TERMINALS: &[&str] = &[
    "foot",
    "footclient",
    "kitty",
    "alacritty",
    "org.wezfurlong.wezterm",
    "com.mitchellh.ghostty",
    "org.gnome.terminal",
    "gnome-terminal",
    "gnome-terminal-server",
    "org.gnome.console",
    "org.gnome.ptyxis",
    "org.kde.konsole",
    "konsole",
    "com.gexperts.tilix",
    "xfce4-terminal",
    "terminator",
    // Terminals of the vekrona desktop, whose xremap config pastes
    // Ctrl+Shift+V in them.
    "vekrona.agent",
    "vekrona.perf",
];

/// The keyboard shortcut that pastes in the focused window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PasteChord {
    CtrlV,
    CtrlShiftV,
}

impl PasteChord {
    /// The chord for a window identified as `app` (`None`: no focused
    /// window, or one without an identity).
    fn for_app(app: Option<&str>) -> Self {
        match app {
            Some(app) if TERMINALS.iter().any(|t| t.eq_ignore_ascii_case(app)) => Self::CtrlShiftV,
            _ => Self::CtrlV,
        }
    }

    /// The modifiers the chord holds while `v` is tapped.
    fn modifiers(self) -> u32 {
        match self {
            Self::CtrlV => CONTROL,
            Self::CtrlShiftV => CONTROL | SHIFT,
        }
    }
}

/// Inject `text` into the focused window.
///
/// Puts `text` on the clipboard, then taps the focused window's paste
/// chord on a virtual keyboard.
///
/// # Errors
///
/// - [`OsError::ClipboardWrite`] — the clipboard could not be set.
/// - [`OsError::InjectionFailed`] — the focused window could not be read
///   over Sway IPC (including Sway not answering in time), or the chord
///   could not be sent (no virtual keyboard protocol, a protocol error, or
///   no answer in time); either way the text is on the clipboard.
pub fn inject_text(text: &str) -> Result<(), OsError> {
    copy_to_clipboard(text)?;
    let app = focused_app()?;
    let chord = PasteChord::for_app(app.as_deref());
    log::info!("inject: focused app {app:?} → {chord:?}");
    virtual_keyboard::tap(&virtual_keyboard::chord(KEY_V, chord.modifiers()))
}

/// The focused window's identity: its Wayland `app_id`, else (`XWayland`)
/// its X11 `class`. `None` when nothing is focused.
fn focused_app() -> Result<Option<String>, OsError> {
    let tree = sway::connect()
        .and_then(|mut sway| sway.get_tree())
        .map_err(|e| OsError::InjectionFailed(format!("cannot read the focused window: {e}")))?;
    Ok(tree
        .find_focused(|node| node.focused)
        .and_then(app_identity))
}

fn app_identity(node: Node) -> Option<String> {
    node.app_id
        .or_else(|| node.window_properties.and_then(|props| props.class))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `app_id`s xremap's terminal matcher lists on the vekrona
    /// desktop, where a physical Super+V becomes Ctrl+Shift+V.
    #[test]
    fn every_terminal_xremap_remaps_pastes_with_ctrl_shift_v() {
        for app in [
            "com.mitchellh.ghostty",
            "foot",
            "org.wezfurlong.wezterm",
            "vekrona.agent",
            "vekrona.perf",
        ] {
            assert_eq!(
                PasteChord::for_app(Some(app)),
                PasteChord::CtrlShiftV,
                "{app}"
            );
        }
    }

    #[test]
    fn terminals_paste_with_ctrl_shift_v() {
        for app in [
            "foot",
            "Alacritty",
            "org.wezfurlong.wezterm",
            "Gnome-terminal-server",
        ] {
            assert_eq!(
                PasteChord::for_app(Some(app)),
                PasteChord::CtrlShiftV,
                "{app}"
            );
        }
    }

    #[test]
    fn other_windows_paste_with_ctrl_v() {
        for app in [
            "firefox",
            "org.mozilla.firefox",
            "",
            "lizard",
            "foot ",
            "xterm",
        ] {
            assert_eq!(PasteChord::for_app(Some(app)), PasteChord::CtrlV, "{app:?}");
        }
    }

    #[test]
    fn no_focused_window_pastes_with_ctrl_v() {
        assert_eq!(PasteChord::for_app(None), PasteChord::CtrlV);
    }

    #[test]
    fn every_chord_holds_control() {
        for chord in [PasteChord::CtrlV, PasteChord::CtrlShiftV] {
            assert_ne!(chord.modifiers() & CONTROL, 0, "{chord:?}");
        }
    }

    #[test]
    fn only_the_terminal_chord_holds_shift() {
        assert_eq!(PasteChord::CtrlV.modifiers() & SHIFT, 0);
        assert_ne!(PasteChord::CtrlShiftV.modifiers() & SHIFT, 0);
    }
}
