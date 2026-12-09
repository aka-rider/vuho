//! The macOS half of the crate's one OS fork (ADR-024; `main.rs` imports it
//! as `platform`): the non-activating `NSPanel` surface
//! ([`window_config`]), the menu-bar status item ([`status_bar`]), the TCC
//! permission set ([`permission`], [`permissions`]), the `CGEventTap`
//! hotkey ([`hotkey_presets`], `app::start_hotkey`), the key bindings, and
//! the entry point. `crate::linux` exports the same seam.

mod main_queue;
pub(crate) mod permissions;
pub(crate) mod window_config;

#[cfg(not(feature = "demo"))]
mod app;
#[cfg(not(feature = "demo"))]
pub(crate) mod hotkey_presets;
#[cfg(not(feature = "demo"))]
pub(crate) mod permission;
#[cfg(not(feature = "demo"))]
mod status_bar;

use gpui::App;
use vuho_domain::ErrorKind;

pub(crate) use window_config as surface;

#[cfg(not(feature = "demo"))]
pub(crate) use app::{configured_trigger, install_tray, prepare_dictation, sync_tray};
#[cfg(not(feature = "demo"))]
pub(crate) use permission::{missing_permissions, Access, Permission};
/// The dictation trigger [`crate::app_status::HotkeyState`] carries: the
/// persisted hotkey preset.
#[cfg(not(feature = "demo"))]
pub(crate) use vuho_settings::HotkeySetting as Trigger;

// `gpui::actions!` generates unit-struct action markers with no way to
// attach doc comments per-item through the macro — the names (`Quit`,
// `SelectSettingsTab`, `ClosePanel`) are self-explanatory, so this is
// scoped in its own module with a single module-level `allow` (narrower
// than a crate-wide one) rather than threading doc text through a macro
// that doesn't support it.
#[allow(missing_docs)]
mod actions {
    gpui::actions!(vuho, [Quit, SelectSettingsTab, ClosePanel]);
}

/// The GPUI application, started as an accessory (no Dock icon,
/// non-activating). Set through `with_windowing(Headless)` because that is
/// the only gpui-pre hook that runs before `NSApplication`'s run loop: on
/// macOS it sets nothing but the `Accessory` activation policy (the
/// platform still opens windows), and gpui-pre applies an `Accessory`
/// policy before launch. Setting it from the `run` callback instead came
/// too late — `didFinishLaunching` had already applied the default
/// `Regular`, so the Dock icon could flash on every launch.
pub(crate) fn application() -> gpui::Application {
    gpui_platform::application().with_windowing(gpui::WindowingRequest::Headless)
}

/// The macOS entry point: GPUI straight away (no command line), with the
/// quit binding in both builds.
pub(crate) fn main() {
    crate::run_app(|cx| {
        bind_quit_hotkey(cx);
        #[cfg(feature = "demo")]
        crate::run_demo(cx);
        #[cfg(not(feature = "demo"))]
        crate::run_production(cx, app::run_with_panel);
    });
}

/// Bind the Cmd+Option+Shift+Q quit action.
///
/// `LSUIElement=true` → no Dock icon, so Cmd+Q is unavailable. This is
/// **not** the primary quit path, despite older documentation here having
/// claimed so: `cx.on_action` dispatches through GPUI's own key-window
/// responder chain, and this app is an accessory app whose panel is created
/// with `focus: false` and, per ADR-021's `setBecomesKeyOnlyIfNeeded`, never
/// takes key status from ordinary clicks — so this binding can only ever
/// fire while some other GPUI window happens to be key. The reliable,
/// always-available quit path — reachable with no window focused at all,
/// which is the app's normal steady state — is the status-bar menu's "Quit
/// Vuho" item (`status_bar.rs`'s `quit:` action). This binding exists
/// purely as a keyboard-only convenience for whenever a window *does*
/// happen to be focused.
fn bind_quit_hotkey(cx: &mut App) {
    cx.bind_keys([gpui::KeyBinding::new(
        "cmd-alt-shift-q",
        actions::Quit,
        None,
    )]);
    cx.on_action(|_: &actions::Quit, _cx: &mut App| {
        std::process::exit(0);
    });
}

/// Raise the native alert a pipeline error of this kind calls for: the
/// Microphone settings shortcut for a TCC denial, nothing beyond the
/// overlay's own error line otherwise.
pub(crate) fn alert_for_error(kind: &ErrorKind) {
    match kind {
        ErrorKind::MicPermissionDenied => permissions::show_microphone_denied(),
        ErrorKind::Other => {}
    }
}
