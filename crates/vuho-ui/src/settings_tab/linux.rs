//! The Settings tab's Linux rows (ADR-024): the microphone dropdown, then
//! how to bind the dictation key. There are no permission rows (Linux has
//! no TCC) and no hotkey presets: Wayland gives an app no global hotkeys,
//! so the key is a Sway binding that runs `vuho --toggle`.

use gpui::{div, prelude::*, Context, Div};
use vuho_os_integration::ToggleServer;

use super::{model_status_line, SettingsTab};
use crate::app_status::HotkeyState;
use crate::theme;

/// The hint, as the Settings tab shows it.
const BINDING_HINT: &str = "Bind a key to `exec vuho --toggle` in your Sway config.";

/// What the row says while the `vuho --toggle` socket is answered.
const SERVER_LISTENING: &str = "✓ Listening for vuho --toggle";

/// What the row says when the `vuho --toggle` socket is not being answered.
const SERVER_FAILED: &str = "Vuho is not answering vuho --toggle; start or stop \
                             dictation from the tray menu, or restart Vuho.";

impl SettingsTab {
    /// Take ownership of the serving `vuho --toggle` server for the rest of
    /// the app's life — called once by `linux::app::run_with_panel`.
    pub(crate) fn connect_toggle_server(&mut self, server: ToggleServer) {
        self.toggle_server = Some(server);
    }

    /// The Linux rows, in order: microphone, dictation key.
    pub(super) fn append_os_rows(
        &self,
        column: Div,
        microphone: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let hotkey_state = &self.status.read(cx).hotkey;
        let toggle_row = render_toggle_row(hotkey_state);
        column
            .child(self.render_mic_row(microphone, cx))
            .child(toggle_row)
    }
}

/// The dictation-key row: the binding hint, then whether Vuho is answering
/// `vuho --toggle` — on `HotkeyState::Failed` (the socket server did not
/// start, or stopped later) with the error that stopped it.
fn render_toggle_row(hotkey_state: &HotkeyState) -> Div {
    let row = div()
        .flex()
        .flex_col()
        .gap_1()
        .child(theme::section_label("Hotkey"))
        .child(model_status_line(BINDING_HINT, theme::TEXT_SECONDARY));
    match hotkey_state {
        HotkeyState::Active(_) => row.child(model_status_line(SERVER_LISTENING, theme::OK_GREEN)),
        HotkeyState::Failed { reason, .. } => row
            .child(model_status_line(SERVER_FAILED, theme::ERROR_RED))
            .child(model_status_line(reason.clone(), theme::ERROR_RED)),
    }
}
