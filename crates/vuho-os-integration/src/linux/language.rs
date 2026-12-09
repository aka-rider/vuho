//! Keyboard language on Sway: follow the active xkb layout over Sway IPC.
//!
//! A background thread subscribes to Sway's `input` events. The layout a
//! physical keyboard switches to is mapped to a language through the xkb
//! registry ([`LayoutLanguages`]) and written to the shared cache
//! [`crate::cached_input_language`] reads. A layout that types no supported
//! language caches `None` (engine auto-detect, ADR-009) with a warning.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use swayipc::{Connection, Event, EventType, Input, InputChange};

use super::xkb_registry::{LayoutLanguages, RegistryError};
use crate::language::store_cached_language;

/// The xkb registry, relative to the xkb config root.
const REGISTRY_FILE: &str = "rules/evdev.xml";

/// Where xkeyboard-config installs the xkb tree (the RPM requires it).
const DEFAULT_XKB_CONFIG_ROOT: &str = "/usr/share/X11/xkb";

/// The variable libxkbcommon (and so Sway) reads to relocate the xkb tree;
/// honoured here so the registry is the one Sway's keymaps came from.
const XKB_CONFIG_ROOT_VAR: &str = "XKB_CONFIG_ROOT";

/// Set by the first [`install_language_watcher`]; the watcher is app-scoped.
static INSTALLED: AtomicBool = AtomicBool::new(false);

/// Why the watcher stopped. Every variant ends language following for the
/// rest of the run, so it is logged as an error.
#[derive(thiserror::Error, Debug)]
enum WatcherError {
    #[error("cannot read the xkb registry {path}: {source}")]
    RegistryRead {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("xkb registry {path}: {source}")]
    Registry {
        path: PathBuf,
        source: RegistryError,
    },
    #[error("sway IPC: {0}")]
    Sway(#[from] swayipc::Error),
    #[error("sway closed the input event stream")]
    StreamEnded,
}

/// Install the app-scoped keyboard-language watcher.
///
/// Spawns the `vuho-language` thread, which reads the current layout once,
/// then re-reads it on every Sway layout change. If Sway is not running, the
/// registry is missing or the IPC connection fails, the thread logs an
/// error and exits, leaving the cache `None` (engine auto-detect).
/// Calling more than once is a logged no-op.
pub fn install_language_watcher() {
    if INSTALLED.swap(true, Ordering::SeqCst) {
        log::warn!("language watcher: already installed — ignoring duplicate install");
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("vuho-language".into())
        .spawn(|| {
            if let Err(e) = watch_layouts() {
                log::error!("language watcher stopped, using engine auto-detect: {e}");
                store_cached_language(None);
            }
        });
    if let Err(e) = spawned {
        log::error!("language watcher: cannot spawn its thread, using engine auto-detect: {e}");
    }
}

/// The xkb registry path: `$XKB_CONFIG_ROOT/rules/evdev.xml`, else the
/// xkeyboard-config default.
pub(super) fn registry_path() -> PathBuf {
    let root = std::env::var_os(XKB_CONFIG_ROOT_VAR)
        .filter(|root| !root.is_empty())
        .map_or_else(|| PathBuf::from(DEFAULT_XKB_CONFIG_ROOT), PathBuf::from);
    root.join(REGISTRY_FILE)
}

fn load_registry() -> Result<LayoutLanguages, WatcherError> {
    let path = registry_path();
    let xml = std::fs::read_to_string(&path).map_err(|source| WatcherError::RegistryRead {
        path: path.clone(),
        source,
    })?;
    LayoutLanguages::parse(&xml).map_err(|source| WatcherError::Registry { path, source })
}

/// Follow the layout until Sway goes away. Subscribes before the initial
/// query, so a switch between the two is not lost.
fn watch_layouts() -> Result<(), WatcherError> {
    let languages = load_registry()?;
    let events = Connection::new()?.subscribe([EventType::Input])?;
    let mut queries = Connection::new()?;
    follow(&languages, followed_layout(&queries.get_inputs()?));
    for event in events {
        let Event::Input(event) = event? else {
            continue;
        };
        match event.change {
            InputChange::XkbLayout if is_physical_keyboard(&event.input) => {
                follow(&languages, event.input.xkb_active_layout_name.as_deref());
            }
            InputChange::XkbKeymap if is_physical_keyboard(&event.input) => {
                follow(&languages, followed_layout(&queries.get_inputs()?));
            }
            _ => {}
        }
    }
    Err(WatcherError::StreamEnded)
}

/// Cache the language `layout` types; warn when it maps to none.
fn follow(languages: &LayoutLanguages, layout: Option<&str>) {
    let language = layout.and_then(|layout| languages.language_of(layout));
    if language.is_none() {
        log::warn!(
            "language watcher: keyboard layout {layout:?} types no supported language — \
             the engine will auto-detect"
        );
    }
    store_cached_language(language.map(str::to_owned));
}

/// The layout of the first physical keyboard. Virtual keyboards — `wtype`
/// creates one for every paste — carry their own throwaway keymap and must
/// not move the language.
fn followed_layout(inputs: &[Input]) -> Option<&str> {
    inputs
        .iter()
        .filter(|input| is_physical_keyboard(input))
        .find_map(|input| input.xkb_active_layout_name.as_deref())
}

/// A libinput-backed keyboard. Sway reports a `libinput` object only for
/// real devices, never for virtual ones (`zwp_virtual_keyboard_v1`).
fn is_physical_keyboard(input: &Input) -> bool {
    input.input_type == "keyboard" && input.libinput.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Inputs as Sway's `get_inputs` reports them on a laptop whose
    /// physical keyboards are preceded by a `wtype` virtual keyboard and a
    /// pointer.
    fn inputs(json: &str) -> Vec<Input> {
        serde_json::from_str(json).expect("valid get_inputs JSON")
    }

    const LAPTOP: &str = r#"[
        {"identifier": "0:0:virtual_keyboard", "name": "virtual keyboard",
         "type": "keyboard", "xkb_active_layout_name": "(unnamed)",
         "xkb_layout_names": ["(unnamed)"], "xkb_active_layout_index": 0},
        {"identifier": "1267:12377:ELAN_Touchpad", "name": "ELAN Touchpad",
         "type": "touchpad", "vendor": 1267, "product": 12377,
         "libinput": {"send_events": "enabled"}},
        {"identifier": "1:1:AT_Translated_Set_2_keyboard",
         "name": "AT Translated Set 2 keyboard", "type": "keyboard",
         "vendor": 1, "product": 1, "xkb_active_layout_name": "Russian",
         "xkb_layout_names": ["English (US)", "Russian"], "xkb_active_layout_index": 1,
         "libinput": {"send_events": "enabled"}},
        {"identifier": "2:2:Second_keyboard", "name": "Second keyboard",
         "type": "keyboard", "vendor": 2, "product": 2,
         "xkb_active_layout_name": "English (US)",
         "xkb_layout_names": ["English (US)"], "xkb_active_layout_index": 0,
         "libinput": {"send_events": "enabled"}}
    ]"#;

    #[test]
    fn the_first_physical_keyboard_sets_the_layout() {
        assert_eq!(followed_layout(&inputs(LAPTOP)), Some("Russian"));
    }

    #[test]
    fn a_virtual_keyboard_alone_sets_no_layout() {
        let only_virtual = r#"[{"identifier": "0:0:virtual_keyboard",
            "name": "virtual keyboard", "type": "keyboard",
            "xkb_active_layout_name": "English (US)"}]"#;
        assert_eq!(followed_layout(&inputs(only_virtual)), None);
    }

    #[test]
    fn no_inputs_set_no_layout() {
        assert_eq!(followed_layout(&[]), None);
    }
}
