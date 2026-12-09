//! Linux (Sway on Wayland, ADR-024): paste via wl-clipboard-rs + `wtype`,
//! keyboard language via Sway IPC and the xkb registry, and the
//! single-instance `vuho --toggle` socket.

mod clipboard;
mod inject;
mod language;
mod sway;
mod toggle;
mod xkb_registry;

pub use inject::inject_text;
pub use language::install_language_watcher;
pub use toggle::{send_toggle, toggle_socket_dir, ToggleInstance, ToggleServer};
