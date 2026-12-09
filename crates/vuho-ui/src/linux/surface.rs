//! The Linux panel surface: a wlr layer-shell surface on the `Overlay`
//! layer, bottom-centered, that never takes keyboard focus (ADR-024) — the
//! counterpart of macOS's non-activating `NSPanel` (`crate::macos::surface`,
//! same functions).
//!
//! **Placement.** The compositor places a layer surface, not the client:
//! anchored to the bottom edge only, Sway centers it horizontally and keeps
//! it [`PANEL_BOTTOM_MARGIN`] above the bottom edge (or above an exclusive
//! zone such as swaybar's). So [`set_frame`] applies only the size —
//! `Window::resize`, which gpui turns into `zwlr_layer_surface_v1.set_size`
//! (`gpui-pre-linux` `wayland/window.rs`, `set_geometry`). Growing a
//! bottom-anchored surface moves its top edge, never its bottom one, which
//! is exactly ADR-021's "height follows the active tab" invariant.
//!
//! **Show / hide.** A layer surface has no "ordered out" state, and gpui
//! ignores `WindowOptions::show` on Wayland: the surface is mapped from
//! creation to exit. Hidden therefore means two things at once — the panel
//! paints nothing ([`visible`] renders an empty element; the window
//! background is transparent, so nothing shows) and its input region is
//! empty ([`order_out`]), so clicks fall through to whatever is below.
//! [`order_front`] restores the full input region. Closing and reopening the
//! window instead would mint a new `WindowHandle` that every drain, the
//! tray and the settings tab hold, and lose the overlay's state.

use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui::{div, px, AnyElement, Bounds, IntoElement, Pixels, Window, WindowKind};

use crate::panel::PANEL_BOTTOM_MARGIN;

/// The compositor-side name of the surface, for Sway `layer_effects` and
/// similar rules.
const NAMESPACE: &str = "vuho";

/// The panel's window kind: an `Overlay`-layer surface anchored to the
/// bottom edge, with no keyboard interactivity (paste must land in the
/// focused app) and no exclusive zone (it floats over windows rather than
/// pushing them aside).
pub(crate) fn window_kind() -> WindowKind {
    WindowKind::LayerShell(LayerShellOptions {
        namespace: NAMESPACE.to_owned(),
        layer: Layer::Overlay,
        anchor: Anchor::BOTTOM,
        exclusive_zone: None,
        exclusive_edge: None,
        margin: Some((px(0.0), px(0.0), PANEL_BOTTOM_MARGIN, px(0.0))),
        keyboard_interactivity: KeyboardInteractivity::None,
    })
}

/// The panel's content as painted: `content` while shown, an empty element
/// while hidden (see the module doc).
pub(crate) fn visible(shown: bool, content: AnyElement) -> AnyElement {
    if shown {
        content
    } else {
        div().into_any_element()
    }
}

/// One-time setup at window creation: the panel starts hidden, so its input
/// region starts empty (it paints nothing until [`order_front`]).
pub(crate) fn apply_window_config(window: &mut Window) {
    order_out(window);
}

/// Let the panel receive pointer input again (the whole surface).
pub(crate) fn order_front(window: &mut Window) {
    window.set_input_region(None);
}

/// Let every click fall through the (now unpainted) panel.
pub(crate) fn order_out(window: &mut Window) {
    window.set_input_region(Some(&[]));
}

/// Resize the surface to `bounds.size`; `bounds.origin` is the
/// compositor's to decide (see the module doc).
pub(crate) fn set_frame(window: &mut Window, bounds: Bounds<Pixels>) {
    window.resize(bounds.size);
}
