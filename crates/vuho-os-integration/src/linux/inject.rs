//! Text injection on Sway: clipboard + a synthesized paste chord.
//!
//! The text goes on the clipboard (wl-clipboard-rs), then `wtype` sends the
//! paste chord through a virtual keyboard. Terminals bind paste to
//! Ctrl+Shift+V (Ctrl+V is a literal ^V there), everything else to Ctrl+V,
//! so the chord follows the focused window's identity from Sway IPC.

use std::process::{Command, Output};

use swayipc::{Connection, Node};

use super::clipboard::copy_to_clipboard;
use crate::OsError;

/// The program that synthesizes the paste chord (Fedora's `wtype`).
const WTYPE: &str = "wtype";

/// Window identities that paste with Ctrl+Shift+V: Wayland `app_id`s and
/// X11 `class`es, compared case-insensitively. Not listed on purpose:
/// xterm and urxvt, which bind neither chord to clipboard paste by default.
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

    /// `wtype` arguments that press and release the chord.
    fn wtype_args(self) -> &'static [&'static str] {
        match self {
            Self::CtrlV => &["-M", "ctrl", "-P", "v", "-p", "v", "-m", "ctrl"],
            Self::CtrlShiftV => &[
                "-M", "ctrl", "-M", "shift", "-P", "v", "-p", "v", "-m", "shift", "-m", "ctrl",
            ],
        }
    }
}

/// Inject `text` into the focused window.
///
/// Puts `text` on the clipboard, then sends the focused window's paste
/// chord with `wtype`.
///
/// # Errors
///
/// - [`OsError::ClipboardWrite`] — the clipboard could not be set.
/// - [`OsError::InjectionFailed`] — the focused window could not be read
///   over Sway IPC, or `wtype` could not run or exited non-zero (carrying
///   its stderr); either way the text is on the clipboard.
pub fn inject_text(text: &str) -> Result<(), OsError> {
    copy_to_clipboard(text)?;
    let app = focused_app()?;
    let chord = PasteChord::for_app(app.as_deref());
    log::info!("inject: focused app {app:?} → {chord:?}");
    wtype_result(Command::new(WTYPE).args(chord.wtype_args()).output())
}

/// The focused window's identity: its Wayland `app_id`, else (`XWayland`)
/// its X11 `class`. `None` when nothing is focused.
fn focused_app() -> Result<Option<String>, OsError> {
    let tree = Connection::new()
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

/// Turn `wtype`'s spawn result and exit status into the injection result.
fn wtype_result(output: std::io::Result<Output>) -> Result<(), OsError> {
    let output =
        output.map_err(|e| OsError::InjectionFailed(format!("cannot run {WTYPE}: {e}")))?;
    if output.status.success() {
        return Ok(());
    }
    Err(OsError::InjectionFailed(format!(
        "{WTYPE} {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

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
    fn every_chord_releases_what_it_presses() {
        for chord in [PasteChord::CtrlV, PasteChord::CtrlShiftV] {
            let args = chord.wtype_args();
            let flag_values = |flag: &str| {
                let mut values: Vec<&str> = args
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .filter(|[f, _]| *f == flag)
                    .map(|[_, value]| *value)
                    .collect();
                values.sort_unstable();
                values
            };
            assert_eq!(args.len() % 2, 0, "{chord:?}: flags come in pairs");
            assert_eq!(flag_values("-M"), flag_values("-m"), "{chord:?} modifiers");
            assert_eq!(flag_values("-P"), flag_values("-p"), "{chord:?} keys");
        }
    }

    #[test]
    fn a_failed_wtype_carries_its_status_and_stderr() {
        let output = Output {
            status: ExitStatus::from_raw(1 << 8),
            stdout: Vec::new(),
            stderr: b"Compositor does not support the virtual keyboard protocol\n".to_vec(),
        };
        let Err(OsError::InjectionFailed(reason)) = wtype_result(Ok(output)) else {
            panic!("a non-zero exit must be InjectionFailed");
        };
        assert!(reason.contains("exit status: 1"), "{reason}");
        assert!(reason.ends_with("virtual keyboard protocol"), "{reason}");
    }

    #[test]
    fn a_missing_wtype_is_an_injection_failure() {
        let missing = Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        assert!(matches!(
            wtype_result(missing),
            Err(OsError::InjectionFailed(_))
        ));
    }

    #[test]
    fn a_successful_wtype_injects() {
        let output = Output {
            status: ExitStatus::from_raw(0),
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        assert!(wtype_result(Ok(output)).is_ok());
    }
}
