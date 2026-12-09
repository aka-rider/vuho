//! macOS production startup, once the panel exists: the ADR-016/ADR-021
//! permission gate, the `CGEventTap` hotkey, the menu-bar item, the
//! keyboard-language watcher and microphone prompt, and the ⌘, / Esc
//! bindings. Moved out of `main.rs` and `wiring.rs` when Linux got its own
//! startup (`crate::linux::app`) — the behavior is unchanged.

use std::cell::RefCell;
use std::rc::Rc;

use crossbeam_channel::Sender;
use gpui::{App, Entity, WindowHandle};
use vuho_domain::{DictationCommand, DictationEvent};
use vuho_settings::{HotkeySetting, SettingsStore};

use super::permission::{missing_permissions, Access};
use super::{actions, hotkey_presets, permissions, status_bar};
use crate::app_state::UiCommand;
use crate::app_status::{HotkeyState, StatusModel};
use crate::panel::{self, PanelRoot};
use crate::{event_loop, wiring, Started};

/// The rest of [`crate::run_production`], once the panel window exists:
/// either the permissions-blocked gate or the full production wiring plus
/// the hotkey.
pub(super) fn run_with_panel(started: Started, cx: &mut App) {
    let Started {
        panel,
        settings,
        status,
        settings_tab,
        provision_rx,
    } = started;
    let (ui_tx, ui_rx) = crossbeam_channel::unbounded::<UiCommand>();
    let missing = missing_permissions();
    if !missing.is_empty() {
        run_gate_blocked(cx, panel, &status, missing, ui_tx, ui_rx);
        return;
    }

    let cmd_tx = wiring::wire_production(
        panel,
        &settings,
        ui_tx,
        ui_rx,
        provision_rx,
        status.clone(),
        cx,
    );
    let hotkey = start_hotkey(&cmd_tx, &settings, &status, cx);
    settings_tab.update(cx, |tab, _cx| {
        tab.connect_hotkey(Rc::new(RefCell::new(hotkey)), cmd_tx);
    });
    bind_select_settings_tab(cx, panel);
    bind_close_panel(cx, panel);
}

/// The permissions/relaunch-blocked startup path (ADR-021, amending
/// ADR-016): no dictation session is possible yet, so `wiring::wire_production`
/// never runs this launch — the user must grant everything and relaunch.
/// The panel opened on its Settings tab *is* the gate: permission rows live
/// there, and once every grant lands the composite status becomes
/// `RelaunchRequired`, whose relaunch row (also in the Settings tab) is the
/// way forward. Split out of [`run_with_panel`] (CONSTITUTION rule 28).
fn run_gate_blocked(
    cx: &mut App,
    panel: WindowHandle<PanelRoot>,
    status: &Entity<StatusModel>,
    missing: Vec<(super::Permission, Access)>,
    ui_tx: Sender<UiCommand>,
    ui_rx: crossbeam_channel::Receiver<UiCommand>,
) {
    status.update(cx, |model, cx| {
        model.launch_blocked = true;
        // Seeded with the same derivation (`missing_permissions()`)
        // `panel::start_permissions_poll`/`panel::show` (G7) both write
        // through — see `StatusModel::permissions_missing`'s doc comment for
        // the full list of writer sites and why this one synchronous write
        // coexists with them instead of leaving the field to the async ones
        // alone (F4): without it, the tray's very first paint (below, via
        // `status_bar::install`) would see an empty `permissions_missing`
        // and derive `RelaunchRequired` instead of `PermissionsMissing` for
        // one visible frame — `status_bar::install` runs *before*
        // `panel::show` further down (whose own G7 seed would otherwise be
        // the first write), and neither it nor a `cx.spawn`'d poll task
        // runs synchronously inline at this point.
        model.permissions_missing = missing;
        cx.notify();
    });
    status_bar::install(None, ui_tx, &status.read(cx).composite());
    panel::show(panel, panel::Tab::Settings, cx);
    event_loop::spawn_ui_drain(panel, ui_rx, status.clone(), cx);
    bind_select_settings_tab(cx, panel);
    bind_close_panel(cx, panel);
}

/// Bind Cmd+, to open the panel on its Settings tab — the reliable,
/// GPUI-native backup to the status-bar menu's "Open Vuho" (which lands on
/// whichever tab was last active, not necessarily Settings). Bound on both
/// the permissions-blocked and production paths, so it works from the very
/// first launch.
fn bind_select_settings_tab(cx: &mut App, panel: WindowHandle<PanelRoot>) {
    cx.bind_keys([gpui::KeyBinding::new(
        "cmd-,",
        actions::SelectSettingsTab,
        None,
    )]);
    cx.on_action(move |_action: &actions::SelectSettingsTab, cx: &mut App| {
        panel::show(panel, panel::Tab::Settings, cx);
    });
}

/// Bind Esc to close the panel (`panel::hide`, F1) — the keyboard-reachable
/// dismiss path alongside the tab strip's own "✕" button. Bound on both the
/// permissions-blocked and production paths (mirrors
/// [`bind_select_settings_tab`] immediately above), so it works from the
/// very first launch.
///
/// Known regression (ADR-021's `setBecomesKeyOnlyIfNeeded`,
/// `window_config`'s module doc comment): bindings only fire while a GPUI
/// window is key, and the panel now accepts clicks *without* ever becoming
/// key — so this (and ⌘,) stop firing while the panel isn't key. The tab
/// strip's "✕" button and the tray-icon toggle remain always available, so
/// the panel is never unclosable; a global CGEventTap-based Esc is tracked
/// in `TODO.md` if this turns out to be missed in practice.
fn bind_close_panel(cx: &mut App, panel: WindowHandle<PanelRoot>) {
    cx.bind_keys([gpui::KeyBinding::new("escape", actions::ClosePanel, None)]);
    cx.on_action(move |_action: &actions::ClosePanel, cx: &mut App| {
        panel::hide(panel, cx);
    });
}

/// The trigger a fresh `StatusModel` starts out reporting: the persisted
/// hotkey preset (`CapsLock` by default).
pub(crate) fn configured_trigger(settings: &SettingsStore) -> HotkeySetting {
    settings.get().hotkey
}

/// Install the menu-bar item for production: the toggle sends real
/// `DictationCommand`s (the gate path installs it with none).
pub(crate) fn install_tray(
    cmd_tx: Sender<DictationCommand>,
    ui_tx: Sender<UiCommand>,
    initial: &StatusModel,
) {
    status_bar::install(Some(cmd_tx), ui_tx, &initial.composite());
}

/// Reflect `status` in the menu-bar item ([`status_bar::sync`]): its
/// composite state is all the macOS menu shows.
pub(crate) fn sync_tray(status: &StatusModel) {
    status_bar::sync(&status.composite());
}

/// Prepare the OS for dictation on the main thread, before the pipeline
/// starts: install the TIS keyboard-language watcher, then fire the
/// proactive microphone-permission prompt on the pipeline's event channel.
pub(crate) fn prepare_dictation(event_tx: &Sender<DictationEvent>) {
    // TIS is main-thread-only (uncatchable SIGTRAP off-main): install the
    // keyboard-language watcher here, on the main thread, so the pipeline
    // thread reads its cache instead of ever touching TIS itself.
    vuho_os_integration::install_language_watcher(
        objc2::MainThreadMarker::new()
            .expect("prepare_dictation runs on the main thread (called from wire_production)"),
    );

    // Request microphone permission proactively on the main thread.
    // macOS TCC dialogs only appear reliably from the main run-loop;
    // if we wait until vuho_start_stream (called from a background thread),
    // the dialog may never appear and the stream fails silently.
    request_mic_permission_on_startup(event_tx);
}

/// Check microphone permission status at app startup.
///
/// `vuho_stt_engine::mic_permission_status()` reads `AVCaptureDevice`'s TCC
/// authorization status via `vuho-audio` (no `CoreML` model, no engine,
/// involved — this check works before/independent of the warmup in
/// `wiring::spawn_warmup_and_bridge`). On macOS, the system TCC dialog itself is
/// triggered automatically by the first real capture attempt: either this
/// function's own `NotDetermined` branch (which calls
/// `vuho_stt_engine::request_mic_permission`, itself firing
/// `request_mic_access_async` once, fire-and-forget), or, failing that,
/// `ParakeetEngine::start_stream`'s own synchronous precheck the first time
/// a dictation session actually starts. This function only checks and
/// warns/emits; it doesn't block app startup on the user's answer.
///
/// Emits a `DictationEvent::Error { kind: MicPermissionDenied, .. }` on
/// `Denied`/`Restricted`, so the overlay's event drain prompts the user to
/// grant access in System Settings (`event_loop::apply_events`'s
/// `MicPermissionDenied` arm → `permissions::show_microphone_denied`). Under
/// normal startup this branch is unreachable — the ADR-016 preflight gate
/// (`missing_permissions`) already blocks the app before
/// `wiring::wire_production` (and thus this function) ever runs unless Microphone
/// access is `Authorized` — but it closes the TOCTOU window where the grant
/// is revoked in System Settings between the gate's check and this call,
/// which would otherwise leave the user with only the silent log lines this
/// function used to emit and no on-screen signal at all.
///
/// Safe to emit synchronously here despite `wiring.rs`'s general "no modal
/// while the top-level `Application::run` closure holds the app context
/// borrowed" hazard (see [`start_hotkey`]'s doc comment): sending on
/// `event_tx` is not itself modal — the actual `NSAlert::runModal()` call
/// happens later, inside `spawn_event_drain`'s task, which GPUI's
/// `ForegroundExecutor` dispatches to run *after* this closure returns
/// (`ForegroundExecutor::spawn`'s doc: "Enqueues the given Task to run on
/// the main thread at some point in the future" — not synchronously inline).
fn request_mic_permission_on_startup(event_tx: &Sender<DictationEvent>) {
    use vuho_stt_engine::MicAuthStatus;

    match vuho_stt_engine::mic_permission_status() {
        MicAuthStatus::Authorized => log::info!("mic permission: already granted"),
        MicAuthStatus::NotDetermined => {
            // Fire the native TCC dialog now, on the main thread — dialogs
            // only appear reliably from the main run-loop; waiting until a
            // background thread's stream start risks the dialog never
            // appearing at all (see `request_mic_permission`'s own doc).
            let _ = vuho_stt_engine::request_mic_permission();
            log::info!("mic permission: not yet determined — system prompt triggered");
        }
        MicAuthStatus::Denied | MicAuthStatus::Restricted => {
            log::warn!("vuho: microphone access denied");
            log::warn!("vuho: grant access in System Settings → Privacy & Security → Microphone");
            let _ = event_tx.send(DictationEvent::Error {
                message: "Microphone access denied. Grant it in System Settings → Privacy & \
                          Security → Microphone."
                    .to_string(),
                recoverable: true,
                kind: vuho_domain::ErrorKind::MicPermissionDenied,
            });
        }
    }
}

/// Start the global hotkey with the persisted preset (`CapsLock` by default).
///
/// On failure (Accessibility not granted), prompts for the grant; the menu
/// bar still works and the hotkey binds after a relaunch (or after the user
/// grants access and re-selects a preset in the panel's Settings tab).
/// `permissions::prompt_accessibility` is self-deferring, so calling it here
/// — synchronously, inside GPUI's top-level `Application::run` closure — is
/// safe without this function needing its own deferral wrapper.
fn start_hotkey(
    cmd_tx: &Sender<DictationCommand>,
    settings: &SettingsStore,
    status: &Entity<StatusModel>,
    cx: &mut App,
) -> vuho_os_integration::HotkeyListener {
    let mut hotkey = vuho_os_integration::HotkeyListener::new();
    let preset = settings.get().hotkey;
    let config = hotkey_presets::to_hotkey_config(preset);
    log::info!("hotkey: starting with config {config:?}");
    let new_hotkey_state = match hotkey.start(cmd_tx, config) {
        Ok(()) => HotkeyState::Active(preset),
        Err(e) => {
            log::warn!("hotkey: start failed ({e}) — Accessibility not granted?");
            permissions::prompt_accessibility();
            HotkeyState::Failed {
                trigger: preset,
                reason: e.to_string().into(),
            }
        }
    };
    status.update(cx, |model, cx| {
        model.hotkey = new_hotkey_state;
        cx.notify();
    });
    hotkey
}
