//! Keyboard language on Sway: follow the active xkb layout over Sway IPC.
//!
//! A background thread subscribes to Sway's `input` events. The layout a
//! physical keyboard switches to is mapped to a language through the xkb
//! registry ([`LayoutLanguages`]) and written to the shared cache
//! [`crate::cached_input_language`] reads. A layout that types no supported
//! language caches `None` (engine auto-detect, ADR-009) with a warning.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use swayipc::{Connection, Event, EventType, Input, InputChange};

use super::sway;
use super::xkb_registry::{LayoutLanguages, RegistryError};
use crate::language::store_cached_language;

/// The xkb registry, relative to the xkb config root.
const REGISTRY_FILE: &str = "rules/evdev.xml";

/// The registry of the exotic layouts xkeyboard-config installs beside
/// [`REGISTRY_FILE`]; optional, since not every distribution ships it.
const EXTRAS_FILE: &str = "rules/evdev.extras.xml";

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
pub(super) enum WatcherError {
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

/// The xkb config root: `$XKB_CONFIG_ROOT`, else the xkeyboard-config
/// default.
pub(super) fn xkb_config_root() -> PathBuf {
    std::env::var_os(XKB_CONFIG_ROOT_VAR)
        .filter(|root| !root.is_empty())
        .map_or_else(|| PathBuf::from(DEFAULT_XKB_CONFIG_ROOT), PathBuf::from)
}

/// The registry under `root`: [`REGISTRY_FILE`], which must exist, merged
/// with [`EXTRAS_FILE`] when that exists. Either file malformed is an error.
pub(super) fn load_registry(root: &Path) -> Result<LayoutLanguages, WatcherError> {
    let main = root.join(REGISTRY_FILE);
    let mut languages = parse_registry(std::fs::read_to_string(&main), main)?;
    let extras = root.join(EXTRAS_FILE);
    match std::fs::read_to_string(&extras) {
        Err(e) if e.kind() == ErrorKind::NotFound => {
            log::debug!("language watcher: no {}", extras.display());
        }
        read => languages.merge(parse_registry(read, extras)?),
    }
    Ok(languages)
}

/// Parse the registry `path` read as `read`.
fn parse_registry(
    read: std::io::Result<String>,
    path: PathBuf,
) -> Result<LayoutLanguages, WatcherError> {
    match read {
        Ok(xml) => {
            LayoutLanguages::parse(&xml).map_err(|source| WatcherError::Registry { path, source })
        }
        Err(source) => Err(WatcherError::RegistryRead { path, source }),
    }
}

/// Follow the layout until Sway goes away. Subscribes before the initial
/// query, so a switch between the two is not lost.
fn watch_layouts() -> Result<(), WatcherError> {
    let languages = load_registry(&xkb_config_root())?;
    let events = Connection::new()?.subscribe([EventType::Input])?;
    let mut queries = sway::connect()?;
    // The identifier of the keyboard that last switched layout.
    let mut switched: Option<String> = None;
    follow(&languages, followed_layout(&queries.get_inputs()?, None));
    for event in events {
        let Event::Input(event) = event? else {
            continue;
        };
        if !is_physical_keyboard(&event.input) {
            continue;
        }
        match event.change {
            InputChange::XkbLayout => {
                follow(&languages, event.input.xkb_active_layout_name.as_deref());
                switched = Some(event.input.identifier);
            }
            InputChange::XkbKeymap => {
                let inputs = queries.get_inputs()?;
                follow(&languages, followed_layout(&inputs, switched.as_deref()));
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
            "language watcher: keyboard layout {layout:?} types no single supported language — \
             the engine will auto-detect"
        );
    }
    store_cached_language(language.map(str::to_owned));
}

/// The layout of the physical keyboard the language follows when no layout
/// event names one — at startup and after a keymap reload:
///
/// 1. the keyboard that last switched layout (`switched`), while present;
/// 2. else the first with more than one layout, the one a user switches;
/// 3. else the first physical keyboard.
///
/// Laptops list "Power Button", "Video Bus" and "Sleep Button" first, as
/// libinput keyboards with a keymap of their own, so "first keyboard"
/// alone would follow the power button. Rule 3 still does when every
/// keyboard has a single layout and they differ.
///
/// Virtual keyboards — `inject_text` creates one for every paste — carry their
/// own throwaway keymap and are never followed.
fn followed_layout<'a>(inputs: &'a [Input], switched: Option<&str>) -> Option<&'a str> {
    let keyboards = inputs.iter().filter(|input| is_physical_keyboard(input));
    switched
        .and_then(|id| keyboards.clone().find(|input| input.identifier == id))
        .or_else(|| {
            keyboards
                .clone()
                .find(|input| input.xkb_layout_names.len() > 1)
        })
        .or_else(|| keyboards.clone().next())
        .and_then(|input| input.xkb_active_layout_name.as_deref())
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
    /// physical keyboards are preceded by a paste's virtual keyboard and a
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

    /// A laptop as Sway lists it: the ACPI buttons come first and are
    /// libinput keyboards with a single layout of their own.
    const POWER_BUTTON_FIRST: &str = r#"[
        {"identifier": "0:1:Power_Button", "name": "Power Button",
         "type": "keyboard", "xkb_active_layout_name": "English (US)",
         "xkb_layout_names": ["English (US)"], "xkb_active_layout_index": 0,
         "libinput": {"send_events": "enabled"}},
        {"identifier": "0:6:Video_Bus", "name": "Video Bus",
         "type": "keyboard", "xkb_active_layout_name": "English (US)",
         "xkb_layout_names": ["English (US)"], "xkb_active_layout_index": 0,
         "libinput": {"send_events": "enabled"}},
        {"identifier": "1:1:AT_Translated_Set_2_keyboard",
         "name": "AT Translated Set 2 keyboard", "type": "keyboard",
         "xkb_active_layout_name": "German",
         "xkb_layout_names": ["German", "Russian"], "xkb_active_layout_index": 0,
         "libinput": {"send_events": "enabled"}}
    ]"#;

    #[test]
    fn the_keyboard_with_several_layouts_sets_the_layout() {
        assert_eq!(followed_layout(&inputs(LAPTOP), None), Some("Russian"));
    }

    #[test]
    fn single_layout_buttons_listed_first_do_not_set_the_layout() {
        assert_eq!(
            followed_layout(&inputs(POWER_BUTTON_FIRST), None),
            Some("German")
        );
    }

    #[test]
    fn the_keyboard_that_last_switched_sets_the_layout() {
        assert_eq!(
            followed_layout(&inputs(LAPTOP), Some("2:2:Second_keyboard")),
            Some("English (US)")
        );
    }

    #[test]
    fn a_switched_keyboard_that_is_gone_falls_back_to_the_multi_layout_one() {
        for gone in ["lizard", "", "0:0:virtual_keyboard"] {
            assert_eq!(
                followed_layout(&inputs(LAPTOP), Some(gone)),
                Some("Russian"),
                "{gone:?}"
            );
        }
    }

    #[test]
    fn with_single_layout_keyboards_only_the_first_sets_the_layout() {
        let single = r#"[
            {"identifier": "0:1:Power_Button", "name": "Power Button",
             "type": "keyboard", "xkb_active_layout_name": "English (US)",
             "xkb_layout_names": ["English (US)"], "libinput": {}},
            {"identifier": "1:1:kbd", "name": "kbd", "type": "keyboard",
             "xkb_active_layout_name": "German", "xkb_layout_names": ["German"],
             "libinput": {}}
        ]"#;
        assert_eq!(followed_layout(&inputs(single), None), Some("English (US)"));
    }

    #[test]
    fn a_virtual_keyboard_alone_sets_no_layout() {
        let only_virtual = r#"[{"identifier": "0:0:virtual_keyboard",
            "name": "virtual keyboard", "type": "keyboard",
            "xkb_active_layout_name": "English (US)",
            "xkb_layout_names": ["English (US)", "German"]}]"#;
        assert_eq!(followed_layout(&inputs(only_virtual), None), None);
        assert_eq!(
            followed_layout(&inputs(only_virtual), Some("0:0:virtual_keyboard")),
            None
        );
    }

    #[test]
    fn no_inputs_set_no_layout() {
        assert_eq!(followed_layout(&[], None), None);
        assert_eq!(followed_layout(&[], Some("1:1:kbd")), None);
    }

    /// An xkb config root holding the fixture registry and, when given,
    /// an extras file with `extras` as its contents.
    fn xkb_root(extras: Option<&str>) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("rules")).unwrap();
        let fixture = include_str!("testdata/evdev_fixture.xml");
        std::fs::write(root.path().join(REGISTRY_FILE), fixture).unwrap();
        if let Some(extras) = extras {
            std::fs::write(root.path().join(EXTRAS_FILE), extras).unwrap();
        }
        root
    }

    #[test]
    fn the_extras_registry_is_optional() {
        let root = xkb_root(None);
        let languages = load_registry(root.path()).expect("main registry alone loads");
        assert_eq!(languages.language_of("Russian"), Some("ru"));
    }

    #[test]
    fn layouts_in_the_extras_registry_are_mapped() {
        let extras = r"<xkbConfigRegistry><layoutList><layout><configItem>
            <description>Ukrainian (extra)</description>
            <languageList><iso639Id>ukr</iso639Id></languageList>
            </configItem></layout></layoutList></xkbConfigRegistry>";
        let root = xkb_root(Some(extras));
        let languages = load_registry(root.path()).expect("both registries load");
        assert_eq!(languages.language_of("Ukrainian (extra)"), Some("uk"));
        assert_eq!(languages.language_of("Russian"), Some("ru"));
    }

    #[test]
    fn a_malformed_extras_registry_is_an_error() {
        for extras in ["", "<xkbConfigRegistry>", "<lizard/>"] {
            let root = xkb_root(Some(extras));
            assert!(
                matches!(
                    load_registry(root.path()),
                    Err(WatcherError::Registry { .. })
                ),
                "{extras:?}"
            );
        }
    }

    #[test]
    fn a_missing_main_registry_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        assert!(matches!(
            load_registry(root.path()),
            Err(WatcherError::RegistryRead { .. })
        ));
    }
}
