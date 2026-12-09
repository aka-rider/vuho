//! The Linux tray: a freedesktop `StatusNotifierItem` (`ksni`) — the
//! counterpart of macOS's menu-bar item (`crate::macos::status_bar`), with
//! the same menu: the Start/Stop toggle · "Open Vuho" · "Quit Vuho". A left
//! click on the icon opens the panel, like a plain click on macOS. Unlike
//! macOS, it also reports a stopped `vuho --toggle` server (a warning icon,
//! a first menu line and the tooltip naming the error): on Linux that key
//! is the main way to dictate, and the tray is always on screen.
//!
//! The host is whatever `StatusNotifierWatcher` the session runs (swaybar's
//! tray, Waybar's `tray` module). `assume_sni_available(true)` lets Vuho
//! start before that watcher does: a missing watcher is logged and the item
//! appears once one registers, instead of failing the install.
//!
//! `ksni`'s blocking API runs the D-Bus service on its own thread, on the
//! `async-io` runtime zbus already uses in this tree. Menu actions run on
//! that thread, so they only send on channels: the toggle on the dictation
//! command channel, "Open Vuho" as [`UiCommand::OpenPanel`] to the GPUI
//! foreground task (`event_loop::spawn_ui_drain`), the same hop the macOS
//! delegate takes.

use std::cell::RefCell;

use crossbeam_channel::Sender;
use gpui::SharedString;
use ksni::blocking::{Handle, TrayMethods as _};
use ksni::menu::{MenuItem, StandardItem};
use vuho_domain::DictationCommand;

use crate::app_state::UiCommand;
use crate::app_status::{CompositeStatus, HotkeyState, StatusModel, TrayIcon};

thread_local! {
    /// The running tray service, set once by [`install`] on the GPUI main
    /// thread and read by [`sync`] on the same thread.
    static TRAY: RefCell<Option<Handle<VuhoTray>>> = const { RefCell::new(None) };
}

/// What the tray shows, read from the [`StatusModel`].
struct TrayView {
    status: CompositeStatus,
    /// Why `vuho --toggle` stopped working ([`HotkeyState::Failed`]), if it
    /// did.
    trigger_failure: Option<SharedString>,
}

impl TrayView {
    fn of(model: &StatusModel) -> Self {
        let trigger_failure = match &model.hotkey {
            HotkeyState::Active(_) => None,
            HotkeyState::Failed { reason, .. } => Some(reason.clone()),
        };
        Self {
            status: model.composite(),
            trigger_failure,
        }
    }

    /// The composite state's icon, except that an otherwise idle tray warns
    /// while the toggle key is not working.
    fn icon(&self) -> TrayIcon {
        match (self.status.tray_icon(), &self.trigger_failure) {
            (TrayIcon::Idle, Some(_)) => TrayIcon::Maintenance,
            (icon, _) => icon,
        }
    }
}

/// The tray's state: what the service thread renders on every D-Bus
/// property read, plus the senders its menu actions use.
struct VuhoTray {
    view: TrayView,
    cmd_tx: Sender<DictationCommand>,
    ui_tx: Sender<UiCommand>,
}

/// The freedesktop icon-naming-spec name for `icon`, resolved by the tray
/// host's icon theme (Adwaita, hicolor, …).
fn icon_name(icon: TrayIcon) -> &'static str {
    match icon {
        TrayIcon::Idle => "audio-input-microphone",
        TrayIcon::Recording => "media-record",
        TrayIcon::Maintenance => "dialog-warning",
    }
}

impl VuhoTray {
    /// Ask the GPUI foreground task to open (or toggle) the panel.
    /// Best-effort: the drain task may already be gone on shutdown.
    fn open_panel(&self) {
        let _ = self.ui_tx.send(UiCommand::OpenPanel);
    }
}

impl ksni::Tray for VuhoTray {
    fn id(&self) -> String {
        "vuho".to_owned()
    }

    fn title(&self) -> String {
        "Vuho".to_owned()
    }

    fn icon_name(&self) -> String {
        icon_name(self.view.icon()).to_owned()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Vuho".to_owned(),
            description: self
                .view
                .trigger_failure
                .as_ref()
                .map_or_else(String::new, |reason| {
                    format!("The vuho --toggle key stopped working: {reason}")
                }),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.open_panel();
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let failure = self.view.trigger_failure.as_ref().map(|reason| {
            StandardItem {
                label: format!("Toggle key stopped: {reason}"),
                enabled: false,
                ..Default::default()
            }
            .into()
        });
        failure.into_iter().chain(self.standard_menu()).collect()
    }

    fn watcher_offline(&self, reason: ksni::OfflineReason) -> bool {
        log::warn!("tray: no StatusNotifierWatcher ({reason:?}); the icon appears once one starts");
        true
    }
}

impl VuhoTray {
    /// The menu every state shows: the Start/Stop toggle, "Open Vuho",
    /// "Quit Vuho".
    fn standard_menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: self.view.status.menu_title(),
                enabled: self.view.status.toggle_enabled(),
                activate: Box::new(|tray: &mut Self| {
                    log::info!("tray: menu toggle → Toggle");
                    // Best-effort: the bridge/session may already be gone on shutdown.
                    let _ = tray.cmd_tx.send(DictationCommand::Toggle);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Open Vuho".to_owned(),
                activate: Box::new(|tray: &mut Self| tray.open_panel()),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit Vuho".to_owned(),
                // The app's only quit path on Linux (macOS also has
                // ⌘⌥⇧Q); the single-instance lock dies with the process.
                activate: Box::new(|_: &mut Self| std::process::exit(0)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Start the tray service with the dictation toggle wired to `cmd_tx`, and
/// paint `initial` into it. A failure is logged: the panel, the
/// `vuho --toggle` key and the Settings tab all still work without a tray.
pub(crate) fn install(
    cmd_tx: Sender<DictationCommand>,
    ui_tx: Sender<UiCommand>,
    initial: &StatusModel,
) {
    let tray = VuhoTray {
        view: TrayView::of(initial),
        cmd_tx,
        ui_tx,
    };
    match tray.assume_sni_available(true).spawn() {
        Ok(handle) => TRAY.with(|t| *t.borrow_mut() = Some(handle)),
        Err(e) => log::error!("tray: cannot start the StatusNotifierItem service: {e}"),
    }
}

/// The **only** tray mutator: reflect `status` (its composite state and
/// whether the toggle key works) in the menu, the icon and the tooltip. A
/// no-op before [`install`].
pub(crate) fn sync(status: &StatusModel) {
    TRAY.with(|t| {
        let Some(handle) = t.borrow().clone() else {
            return;
        };
        let view = TrayView::of(status);
        if handle.update(move |tray| tray.view = view).is_none() {
            log::error!("tray: the StatusNotifierItem service has stopped");
        }
    });
}

#[cfg(test)]
mod tests {
    use ksni::Tray as _;
    use vuho_domain::ModelStatus;

    use super::*;
    use crate::app_status::EngineState;
    use crate::platform::Trigger;

    /// A tray painted from a ready, idle `StatusModel` whose trigger is
    /// `hotkey`.
    fn tray(hotkey: HotkeyState, recording: bool) -> VuhoTray {
        let model = StatusModel {
            model: Some(ModelStatus::Ready),
            models: Vec::new(),
            engine: EngineState::Ready,
            recording,
            hotkey,
            permissions_missing: Vec::new(),
            launch_blocked: false,
            settings_load_warning: None,
        };
        VuhoTray {
            view: TrayView::of(&model),
            cmd_tx: crossbeam_channel::unbounded().0,
            ui_tx: crossbeam_channel::unbounded().0,
        }
    }

    fn stopped() -> HotkeyState {
        HotkeyState::Failed {
            trigger: Trigger::ToggleCommand,
            reason: "lizard ate the socket".into(),
        }
    }

    fn first_label(tray: &VuhoTray) -> String {
        match tray.menu().into_iter().next() {
            Some(MenuItem::Standard(item)) => item.label,
            _ => panic!("the menu does not start with a plain item"),
        }
    }

    #[test]
    fn a_stopped_toggle_key_shows_as_a_warning_naming_the_error() {
        let tray = tray(stopped(), false);

        assert_eq!(tray.icon_name(), icon_name(TrayIcon::Maintenance));
        assert!(tray
            .tool_tip()
            .description
            .contains("lizard ate the socket"));
        assert_eq!(
            first_label(&tray),
            "Toggle key stopped: lizard ate the socket"
        );
    }

    #[test]
    fn a_working_toggle_key_leaves_the_idle_tray_quiet() {
        let tray = tray(HotkeyState::Active(Trigger::ToggleCommand), false);

        assert_eq!(tray.icon_name(), icon_name(TrayIcon::Idle));
        assert_eq!(tray.tool_tip().description, "");
        assert_eq!(first_label(&tray), CompositeStatus::Ready.menu_title());
    }

    #[test]
    fn a_session_in_progress_keeps_its_recording_icon_and_stop_item() {
        let tray = tray(stopped(), true);

        assert_eq!(tray.icon_name(), icon_name(TrayIcon::Recording));
        let labels: Vec<String> = tray
            .menu()
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::Standard(item) => Some(item.label),
                _ => None,
            })
            .collect();
        assert!(
            labels.contains(&CompositeStatus::Recording.menu_title()),
            "{labels:?}"
        );
    }
}
