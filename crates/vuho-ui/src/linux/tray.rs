//! The Linux tray: a freedesktop `StatusNotifierItem` (`ksni`) — the
//! counterpart of macOS's menu-bar item (`crate::macos::status_bar`), with
//! the same menu: the Start/Stop toggle · "Open Vuho" · "Quit Vuho". A left
//! click on the icon opens the panel, like a plain click on macOS.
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
use ksni::blocking::{Handle, TrayMethods as _};
use ksni::menu::{MenuItem, StandardItem};
use vuho_domain::DictationCommand;

use crate::app_state::UiCommand;
use crate::app_status::{CompositeStatus, TrayIcon};

thread_local! {
    /// The running tray service, set once by [`install`] on the GPUI main
    /// thread and read by [`sync`] on the same thread.
    static TRAY: RefCell<Option<Handle<VuhoTray>>> = const { RefCell::new(None) };
}

/// The tray's state: what the service thread renders on every D-Bus
/// property read, plus the senders its menu actions use.
struct VuhoTray {
    status: CompositeStatus,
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
        icon_name(self.status.tray_icon()).to_owned()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.open_panel();
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: self.status.menu_title(),
                enabled: self.status.toggle_enabled(),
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

    fn watcher_offline(&self, reason: ksni::OfflineReason) -> bool {
        log::warn!("tray: no StatusNotifierWatcher ({reason:?}); the icon appears once one starts");
        true
    }
}

/// Start the tray service with the dictation toggle wired to `cmd_tx`, and
/// paint `initial` into it. A failure is logged: the panel, the
/// `vuho --toggle` key and the Settings tab all still work without a tray.
pub(crate) fn install(
    cmd_tx: Sender<DictationCommand>,
    ui_tx: Sender<UiCommand>,
    initial: &CompositeStatus,
) {
    let tray = VuhoTray {
        status: initial.clone(),
        cmd_tx,
        ui_tx,
    };
    match tray.assume_sni_available(true).spawn() {
        Ok(handle) => TRAY.with(|t| *t.borrow_mut() = Some(handle)),
        Err(e) => log::error!("tray: cannot start the StatusNotifierItem service: {e}"),
    }
}

/// The **only** tray mutator: reflect one [`CompositeStatus`] in the toggle
/// item's label/enabled state and the icon. A no-op before [`install`].
pub(crate) fn sync(status: &CompositeStatus) {
    TRAY.with(|t| {
        let Some(handle) = t.borrow().clone() else {
            return;
        };
        let status = status.clone();
        if handle.update(move |tray| tray.status = status).is_none() {
            log::error!("tray: the StatusNotifierItem service has stopped");
        }
    });
}
