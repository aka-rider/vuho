//! Vuho: a single, always-on-top panel (`panel::PanelRoot`), bottom-center,
//! always mouse-interactive but never keyboard-focused (ADR-021). One tabbed
//! presentation (Overlay / Settings) — the active tab, not the entry point,
//! decides the window height. This replaces the former three-window design
//! (a hidden overlay popup, a lazily-opened settings window, and a separate
//! permission/model readiness window).
//!
//! --demo mode: `cargo run -p vuho-ui --no-default-features --features demo`
//! simulates dictation events with synthetic transcript updates, no mic or
//! engine required — the panel has no tab strip in demo mode (no
//! `StatusModel`/`SettingsTab`/permissions to show a Settings tab of).
//!
//! **One OS fork (ADR-024):** everything that talks to the OS lives in the
//! `macos` module (`NSPanel`, the menu-bar item, TCC permissions, the
//! `CGEventTap` hotkey, the key bindings) or the `linux` module (the
//! layer-shell surface, the `StatusNotifierItem` tray, the `vuho --toggle`
//! socket and its command line), imported here as `platform`. Both export
//! the same seam — the panel surface, the tray, the dictation trigger, the
//! permission set — so the rest of the crate is OS-neutral. Each OS also
//! owns its entry point (`platform::main`): what happens before GPUI starts
//! and once the panel exists differs (macOS: the permission gate and the
//! hotkey; Linux: `--toggle`, the single-instance claim and the socket).
//!
//! Module map (WP10 split of a former 808+-line `main.rs`, WP6 rehaul):
//! [`panel`] owns the window itself and its geometry; [`event_loop`] owns
//! the poll-and-apply drains + hide/stale-detection logic shared by both
//! production and demo; [`wiring`] owns production-only startup (dictation
//! session, provisioning, tray); `demo` (only compiled with `--features
//! demo`) owns the synthetic event generator.

// The two builds are exclusive (`Cargo.toml`'s `[features]`): `production`
// pulls in the dependencies only it uses, `demo` replaces its entry path.
#[cfg(all(feature = "demo", feature = "production"))]
compile_error!(
    "the demo build excludes production: build it with `--no-default-features --features demo`"
);
#[cfg(not(any(feature = "demo", feature = "production")))]
compile_error!("enable one build: the default `production` feature, or `demo`");

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;

mod overlay;
mod panel;
// Settings, status and provisioning are production-only wiring
// (`wiring::wire_production` installs them; demo mode has no tray or
// settings) — cfg-gated so they aren't dead code under `--features demo`.
#[cfg(not(feature = "demo"))]
mod app_state;
#[cfg(not(feature = "demo"))]
mod app_status;
// The `Assets` `AssetSource` (icons/*.svg) is always compiled — the panel's
// tab strip (production only) needs the icons, and the demo build still
// creates the same GPUI `gpui_platform::application().with_assets(..)`.
mod assets;
#[cfg(not(feature = "demo"))]
mod controls;
#[cfg(feature = "demo")]
mod demo;
mod event_loop;
#[cfg(not(feature = "demo"))]
mod readiness;
#[cfg(all(test, not(feature = "demo")))]
mod scratch_dir;
#[cfg(not(feature = "demo"))]
mod settings_tab;
mod theme;
#[cfg(not(feature = "demo"))]
mod wiring;

use gpui::App;
#[cfg(not(feature = "demo"))]
use gpui::{AppContext as _, Entity};

fn main() {
    // Default to `info` — env_logger's own default is `error`, which silently
    // discards every `info!` in the pipeline. `RUST_LOG` still overrides.
    // Dependencies that log routine internals at `info` are kept to
    // warnings: zbus (the Linux tray's D-Bus) logs every handshake step,
    // partly as `tracing::span` records; ONNX Runtime (`ort`) logs ~60
    // graph-optimizer lines per session, and Silero VAD opens one session
    // per dictation; hf-hub's Xet transfer (`xet*`) logs every chunk and
    // concurrency step of a model download.
    if let Err(e) = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(
        "info,zbus=warn,tracing::span=warn,ort=warn,xet=warn,xet_client=warn,xet_data=warn",
    ))
    .try_init()
    {
        log::warn!("vuho: failed to init logger: {e}");
    }
    platform::main();
}

/// Start GPUI — the OS's [`platform::application`], with the crate's
/// assets — then hand over to `setup`: the one GPUI entry both OSes'
/// `platform::main` go through.
fn run_app(setup: impl FnOnce(&mut App) + 'static) {
    platform::application()
        .with_assets(assets::Assets)
        .run(setup);
}

/// The demo entry path: open the panel and feed it synthetic events.
#[cfg(feature = "demo")]
fn run_demo(cx: &mut App) {
    cx.spawn(async move |cx: &mut gpui::AsyncApp| {
        let Some(panel) = panel::create_panel(cx).await else {
            return;
        };
        cx.update(|cx| demo::run_demo_mode(panel, cx));
    })
    .detach();
}

/// Everything [`run_production`] builds before the OS-specific half of
/// startup takes over: the panel window, the settings store, the shared
/// `StatusModel`/`SettingsTab` entities, and the provisioning channel's
/// receiving half (its sender already lives in `settings_tab`).
#[cfg(not(feature = "demo"))]
pub(crate) struct Started {
    pub(crate) panel: gpui::WindowHandle<panel::PanelRoot>,
    pub(crate) settings: std::sync::Arc<vuho_settings::SettingsStore>,
    pub(crate) status: Entity<app_status::StatusModel>,
    pub(crate) settings_tab: Entity<settings_tab::SettingsTab>,
    pub(crate) provision_rx: crossbeam_channel::Receiver<wiring::ProvisionCommand>,
}

/// The production entry path (`--features demo` never reaches this). Builds
/// everything that must exist *before* the OS decides how startup proceeds
/// (macOS: whether it is blocked on a missing permission): the settings
/// store, the `StatusModel`/`SettingsTab` entities (shared by the panel and,
/// once wiring runs, the dictation session), and the panel itself — then
/// hands the lot to `finish` (`platform`'s `run_with_panel`) once GPUI has
/// opened the window. See ARCHITECTURE.md ADR-021 — this is the merged
/// preflight-gate-into-panel design that replaces the old
/// `run_preflight_gate_and_check_if_blocked`.
#[cfg(not(feature = "demo"))]
fn run_production(cx: &mut App, finish: impl FnOnce(Started, &mut App) + 'static) {
    use std::sync::Arc;

    use crossbeam_channel::unbounded;

    // Single owner of the settings file for the process (CONSTITUTION rule 1).
    let settings = Arc::new(vuho_settings::SettingsStore::load_or_default());

    let (provision_tx, provision_rx) = unbounded::<wiring::ProvisionCommand>();

    let status = build_status_model(&settings, cx);
    let settings_tab = cx.new(|cx| {
        settings_tab::SettingsTab::new(status.clone(), settings.clone(), provision_tx, cx)
    });
    cx.spawn(async move |cx: &mut gpui::AsyncApp| {
        let Some(panel) = panel::create_panel(status.clone(), settings_tab.clone(), cx).await
        else {
            return;
        };
        let started = Started {
            panel,
            settings,
            status,
            settings_tab,
            provision_rx,
        };
        cx.update(|cx| finish(started, cx));
    })
    .detach();
}

/// Build the shared `StatusModel` entity and wire the tray-sync observer.
/// Split out of [`run_production`] (CONSTITUTION rule 28).
///
/// `initial_trigger`/`settings_load_warning` are read from `settings` up
/// front, not inside the `cx.new` builder closure below: `cx.new` requires
/// its builder closure to be `'static`, which a closure borrowing `settings`
/// (still needed by value further down in `run_production`) cannot satisfy.
///
/// Initial `hotkey` is `Active(trigger)`, corrected to `Failed` by the OS's
/// trigger start (macOS `start_hotkey`, Linux `serve_toggle`) if it actually
/// fails — a transient over-optimistic read for however long that takes.
#[cfg(not(feature = "demo"))]
fn build_status_model(
    settings: &vuho_settings::SettingsStore,
    cx: &mut App,
) -> Entity<app_status::StatusModel> {
    use app_status::{EngineState, HotkeyState, StatusModel};

    let initial_trigger = platform::configured_trigger(settings);
    // `SharedString::from(&str)` requires the borrow to be `'static`
    // (`SharedString` wraps `ArcCow<'static, str>`) — `load_warning()`'s
    // `&str` is borrowed from `settings` itself, so it must be turned into
    // an owned `String` first.
    let settings_load_warning = settings
        .load_warning()
        .map(|warning| gpui::SharedString::from(warning.to_owned()));

    let status = cx.new(|_| StatusModel {
        model: None,
        models: Vec::new(),
        engine: EngineState::Loading,
        recording: false,
        hotkey: HotkeyState::Active(initial_trigger),
        permissions_missing: Vec::new(),
        launch_blocked: false,
        settings_load_warning,
    });
    // Keep the tray in sync with every future `StatusModel` change — cheap
    // no-op until the tray is actually installed (`platform`'s
    // `run_with_panel`, whichever startup branch it takes).
    cx.observe(&status, |status, cx| {
        platform::sync_tray(status.read(cx));
    })
    .detach();
    status
}
