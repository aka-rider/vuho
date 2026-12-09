//! Linux production startup (ADR-024): the command line, the single-instance
//! claim, and — once the panel exists — the production wiring plus the
//! `vuho --toggle` socket server, which is Linux's dictation trigger (Sway
//! binds a key to `exec vuho --toggle`; Wayland has no global hotkeys).
//!
//! Order, and why: `vuho --toggle` is a client that must never start GPUI or
//! touch the lock, so the command line is read first. A plain `vuho` then
//! claims the single-instance lock and binds the socket *before* GPUI opens
//! any window, so a second launch exits instead of showing a second panel.
//! The claimed socket starts answering only once the command channel exists
//! (`wire_production`); toggles sent meanwhile wait in its backlog. From
//! then on the `vuho-toggle-watch` thread waits for the server to stop on
//! its own and reports it as `HotkeyState::Failed`, so the user learns that
//! the toggle key stopped working instead of pressing it to no effect.

use std::ffi::OsString;

use crossbeam_channel::{Receiver, RecvError, Sender};
use gpui::{App, Entity};
use vuho_domain::DictationEvent;
use vuho_os_integration::{OsError, ToggleInstance};
use vuho_settings::SettingsStore;

use super::Trigger;
use crate::app_state::UiCommand;
use crate::app_status::{HotkeyState, StatusModel};
use crate::settings_tab::SettingsTab;
use crate::{wiring, Started};

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    /// No arguments: run the app.
    Run,
    /// `--toggle`: tell the running instance to start or stop dictating.
    Toggle,
}

/// The command line was not understood; carries the usage text to print.
#[derive(Debug, PartialEq, Eq)]
struct UsageError(String);

/// The usage line printed for an unknown command line.
const USAGE: &str = "usage: vuho [--toggle]";

/// Parse the arguments after the program name.
fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Command, UsageError> {
    let args: Vec<OsString> = args.into_iter().collect();
    match args.as_slice() {
        [] => Ok(Command::Run),
        [flag] if flag == "--toggle" => Ok(Command::Toggle),
        _ => Err(UsageError(format!(
            "vuho: unexpected arguments {args:?}\n{USAGE}"
        ))),
    }
}

/// Exit status of a failed `--toggle` or a failed single-instance claim.
const EXIT_FAILURE: i32 = 1;
/// Exit status of a command line that was not understood.
const EXIT_USAGE: i32 = 2;

/// The Linux production entry point; never returns.
pub(super) fn main() {
    let code = match parse_args(std::env::args_os().skip(1)) {
        Ok(Command::Toggle) => toggle(),
        Ok(Command::Run) => run(),
        Err(UsageError(usage)) => {
            eprintln!("{usage}");
            EXIT_USAGE
        }
    };
    std::process::exit(code);
}

/// `vuho --toggle`: deliver one toggle to the running instance. Returns the
/// exit status.
fn toggle() -> i32 {
    match vuho_os_integration::toggle_socket_dir()
        .and_then(|dir| vuho_os_integration::send_toggle(&dir))
    {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("vuho --toggle: {e}");
            EXIT_FAILURE
        }
    }
}

/// `vuho`: become the single instance, then run GPUI until the process
/// exits (the tray's Quit). Returns, with the exit status, only if the claim
/// fails.
fn run() -> i32 {
    let instance = match vuho_os_integration::toggle_socket_dir()
        .and_then(|dir| ToggleInstance::claim(&dir))
    {
        Ok(instance) => instance,
        Err(e) => {
            eprintln!("vuho: {e}");
            return EXIT_FAILURE;
        }
    };
    crate::run_app(move |cx| {
        crate::run_production(cx, move |started, cx| run_with_panel(started, instance, cx));
    });
    0
}

/// The rest of [`crate::run_production`], once the panel window exists: the
/// production wiring (there is no permission gate on Linux), then the toggle
/// socket server feeding the command channel it returns.
fn run_with_panel(started: Started, instance: ToggleInstance, cx: &mut App) {
    let Started {
        panel,
        settings,
        status,
        settings_tab,
        provision_rx,
    } = started;
    let (ui_tx, ui_rx) = crossbeam_channel::unbounded::<UiCommand>();
    let cmd_tx = wiring::wire_production(
        panel,
        &settings,
        ui_tx.clone(),
        ui_rx,
        provision_rx,
        status.clone(),
        cx,
    );
    serve_toggle(instance, &cmd_tx, ui_tx, &status, &settings_tab, cx);
}

/// Start answering `vuho --toggle` on the claimed socket, watch it for a
/// later failure ([`watch_toggle_failures`], reporting on `ui_tx`), and hand
/// the server to the Settings tab, which holds it for the app's lifetime
/// (as it holds the macOS hotkey listener). A failure, now or later, leaves
/// dictation reachable from the tray only, and says so in `StatusModel`
/// ([`HotkeyState::Failed`] with the error: shown in the panel, the
/// Settings tab and the tray).
fn serve_toggle(
    instance: ToggleInstance,
    cmd_tx: &Sender<vuho_domain::DictationCommand>,
    ui_tx: Sender<UiCommand>,
    status: &Entity<StatusModel>,
    settings_tab: &Entity<SettingsTab>,
    cx: &mut App,
) {
    let state = match instance.serve(cmd_tx) {
        Ok(server) => {
            if let Err(e) = watch_toggle_failures(server.failures().clone(), ui_tx) {
                log::error!("toggle: cannot watch the vuho --toggle server; if it stops, nothing will say so: {e}");
            }
            settings_tab.update(cx, |tab, _cx| tab.connect_toggle_server(server));
            HotkeyState::Active(Trigger::ToggleCommand)
        }
        Err(e) => {
            log::error!("toggle: cannot serve vuho --toggle: {e}");
            toggle_failed(&e)
        }
    };
    status.update(cx, |model, cx| {
        model.hotkey = state;
        cx.notify();
    });
}

/// Wait, on the `vuho-toggle-watch` thread, for the toggle server to stop
/// on its own (`failures` delivers the error) and send it to the UI as
/// [`UiCommand::TriggerFailed`]. The thread ends after that one report, or
/// without a report when the server was stopped on purpose (`failures`
/// disconnects empty).
///
/// # Errors
///
/// The thread could not be spawned.
fn watch_toggle_failures(
    failures: Receiver<OsError>,
    ui_tx: Sender<UiCommand>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("vuho-toggle-watch".into())
        .spawn(move || match failures.recv() {
            Ok(e) => {
                if ui_tx
                    .send(UiCommand::TriggerFailed(toggle_failed(&e)))
                    .is_err()
                {
                    log::warn!("toggle: stopped ({e}), but the UI is gone and cannot show it");
                }
            }
            Err(RecvError) => log::debug!("toggle: the server was stopped; stop watching it"),
        })
        .map(drop)
}

/// The trigger state that reports `error` as why `vuho --toggle` stopped
/// working.
fn toggle_failed(error: &OsError) -> HotkeyState {
    HotkeyState::Failed {
        trigger: Trigger::ToggleCommand,
        reason: error.to_string().into(),
    }
}

/// The trigger a fresh `StatusModel` starts out reporting: always the
/// `vuho --toggle` key (there is no preset to read from `_settings`).
pub(crate) fn configured_trigger(_settings: &SettingsStore) -> Trigger {
    Trigger::ToggleCommand
}

/// Prepare the OS for dictation before the pipeline starts: install the
/// Sway keyboard-layout watcher. There is no microphone permission to ask
/// for (capture opens or fails at session start), so `_event_tx` carries
/// nothing here.
pub(crate) fn prepare_dictation(_event_tx: &Sender<DictationEvent>) {
    vuho_os_integration::install_language_watcher();
}

#[cfg(test)]
mod tests {
    use vuho_domain::DictationCommand;
    use vuho_os_integration::ToggleServer;

    use super::*;
    use crate::scratch_dir::ScratchDir;

    /// A toggle server serving in a fresh runtime directory, its command
    /// channel's receiving end, and the UI channel its watcher reports on.
    struct Watched {
        dir: ScratchDir,
        server: ToggleServer,
        commands: Receiver<DictationCommand>,
        ui: Receiver<UiCommand>,
    }

    fn watched_server() -> Watched {
        let dir = ScratchDir::new("toggle-watch");
        let (cmd_tx, commands) = crossbeam_channel::unbounded();
        let server = ToggleInstance::claim(dir.path())
            .and_then(|instance| instance.serve(&cmd_tx))
            .expect("serve vuho --toggle");
        let (ui_tx, ui) = crossbeam_channel::unbounded();
        watch_toggle_failures(server.failures().clone(), ui_tx).expect("spawn the watcher");
        Watched {
            dir,
            server,
            commands,
            ui,
        }
    }

    #[test]
    fn a_toggle_server_that_stops_on_its_own_turns_the_trigger_failed_with_its_error() {
        let Watched {
            dir,
            server: _server,
            commands,
            ui,
        } = watched_server();
        drop(commands);

        // Nothing receives the toggle any more: the server answers with an
        // error and stops serving.
        assert!(vuho_os_integration::send_toggle(dir.path()).is_err());

        let Ok(UiCommand::TriggerFailed(state)) = ui.recv() else {
            panic!("the watcher reported nothing");
        };
        assert_eq!(state, toggle_failed(&OsError::ToggleCommandsClosed));
        assert!(ui.recv().is_err(), "one report, then the watcher ends");
    }

    #[test]
    fn a_toggle_server_stopped_on_purpose_reports_nothing() {
        let Watched {
            dir: _dir,
            mut server,
            commands: _commands,
            ui,
        } = watched_server();

        server.stop();

        assert!(ui.recv().is_err(), "the watcher ends without a report");
    }

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn no_arguments_runs_the_app() {
        assert_eq!(parse_args(args(&[])), Ok(Command::Run));
    }

    #[test]
    fn toggle_flag_asks_the_running_instance_to_toggle() {
        assert_eq!(parse_args(args(&["--toggle"])), Ok(Command::Toggle));
    }

    #[test]
    fn anything_else_is_a_usage_error_naming_the_arguments() {
        for bad in [
            &["--togle"][..],
            &["toggle"],
            &["--toggle", "--toggle"],
            &["--toggle", "extra"],
            &[""],
            &["lizard"],
        ] {
            let Err(UsageError(text)) = parse_args(args(bad)) else {
                panic!("{bad:?} was accepted");
            };
            assert!(text.contains(USAGE), "{text}");
            assert!(text.contains(bad[0]), "{text}");
        }
    }
}
