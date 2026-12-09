//! Text injection on Sway: clipboard + a synthesized paste chord.
//!
//! The text goes on the clipboard (wl-clipboard-rs), then `wtype` sends the
//! paste chord through a virtual keyboard. Terminals bind paste to
//! Ctrl+Shift+V (Ctrl+V is a literal ^V there), everything else to Ctrl+V,
//! so the chord follows the focused window's identity from Sway IPC.

use std::io::{ErrorKind, Read};
use std::process::{Child, ChildStderr, Command, Output, Stdio};
use std::time::Duration;

use crossbeam_channel::{bounded, RecvTimeoutError};
use swayipc::Node;

use super::clipboard::copy_to_clipboard;
use super::sway;
use crate::OsError;

/// The program that synthesizes the paste chord (Fedora's `wtype`).
const WTYPE: &str = "wtype";

/// How long `wtype` may take to press and release the chord; it normally
/// exits within milliseconds. A `wtype` that outlives this is killed.
const WTYPE_TIMEOUT: Duration = Duration::from_secs(2);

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
///   over Sway IPC (including Sway not answering in time), or `wtype` could
///   not run, exited non-zero (carrying its stderr) or timed out; either way
///   the text is on the clipboard.
pub fn inject_text(text: &str) -> Result<(), OsError> {
    copy_to_clipboard(text)?;
    let app = focused_app()?;
    let chord = PasteChord::for_app(app.as_deref());
    log::info!("inject: focused app {app:?} → {chord:?}");
    let mut wtype = Command::new(WTYPE);
    wtype.args(chord.wtype_args());
    wtype_result(output_within(wtype, WTYPE_TIMEOUT))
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

/// Run `command` with no input and its stdout discarded, and collect its
/// exit status and stderr — unless it is still running after `timeout`:
/// then kill it and fail with [`ErrorKind::TimedOut`].
///
/// "Finished" is observed as the end of its stderr, which a process closes
/// when it exits; a helper that closed its stderr early and then hung would
/// still block the final `wait`.
fn output_within(mut command: Command, timeout: Duration) -> std::io::Result<Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let waited = match child.stderr.take() {
        Some(stderr) => wait_within(&mut child, stderr, timeout),
        None => Err(std::io::Error::other("the child's stderr was not piped")),
    };
    if waited.is_err() {
        kill(&mut child)?;
    }
    waited
}

/// Wait for `child` to close `stderr` (collecting it) and exit, for at most
/// `timeout`. On an error `child` may still run.
fn wait_within(
    child: &mut Child,
    stderr: ChildStderr,
    timeout: Duration,
) -> std::io::Result<Output> {
    let (sender, finished) = bounded(1);
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("vuho-wtype-stderr".into())
            .spawn_scoped(scope, move || {
                // Never fails: `finished` lives until the scope has joined.
                drop(sender.send(read_to_end(stderr)));
            })?;
        match finished.recv_timeout(timeout) {
            Ok(stderr) => Ok(Output {
                status: child.wait()?,
                stdout: Vec::new(),
                stderr: stderr?,
            }),
            Err(RecvTimeoutError::Timeout) => {
                // The reader returns once the killed child's stderr closes,
                // so the scope's join cannot hang.
                kill(child)?;
                Err(std::io::Error::new(
                    ErrorKind::TimedOut,
                    format!("still running after {timeout:?}, killed"),
                ))
            }
            Err(RecvTimeoutError::Disconnected) => Err(std::io::Error::other(
                "the stderr reader thread ended without a result",
            )),
        }
    })
}

fn read_to_end(mut stderr: ChildStderr) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    stderr.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Kill `child` and reap it. Killing one that already exited is not an
/// error (`Child::kill` returns `Ok` for a child not yet reaped).
fn kill(child: &mut Child) -> std::io::Result<()> {
    child.kill()?;
    child.wait().map(drop)
}

/// Turn `wtype`'s run result and exit status into the injection result.
fn wtype_result(output: std::io::Result<Output>) -> Result<(), OsError> {
    let output = output.map_err(|e| match e.kind() {
        ErrorKind::TimedOut => OsError::InjectionFailed(format!("{WTYPE} timed out: {e}")),
        _ => OsError::InjectionFailed(format!("cannot run {WTYPE}: {e}")),
    })?;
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
    fn a_timed_out_wtype_is_an_injection_failure() {
        let timed_out = Err(std::io::Error::from(ErrorKind::TimedOut));
        let Err(OsError::InjectionFailed(reason)) = wtype_result(timed_out) else {
            panic!("a timeout must be InjectionFailed");
        };
        assert!(reason.starts_with("wtype timed out"), "{reason}");
    }

    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    /// Never exits on its own, like a `wtype` stuck on a hung compositor.
    const HANGS: &str = "exec tail -f /dev/null";

    /// Bounds only a failing test; a passing one returns as the child exits.
    const GENEROUS: Duration = Duration::from_secs(10);

    #[test]
    fn a_helper_that_finishes_in_time_reports_its_status_and_stderr() {
        let output = output_within(shell("echo lizard >&2; exit 3"), GENEROUS).unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(output.stderr, b"lizard\n");
    }

    #[test]
    fn a_helper_that_hangs_is_killed_at_the_timeout() {
        let error = output_within(shell(HANGS), Duration::from_millis(50)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut, "{error}");
    }

    #[test]
    fn a_zero_timeout_times_out_at_once() {
        let error = output_within(shell(HANGS), Duration::ZERO).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut, "{error}");
    }

    #[test]
    fn a_missing_helper_fails_to_spawn() {
        let error = output_within(Command::new("/nonexistent/lizard"), GENEROUS).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound, "{error}");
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
