//! Key taps through a Wayland virtual keyboard (`zwp_virtual_keyboard_v1`),
//! in process: no helper program, and no `/dev/uinput`.
//!
//! [`tap`] connects to the compositor, creates a virtual keyboard on the
//! first seat, uploads [`KEYMAP`], sends the events, destroys the keyboard
//! and disconnects. One connection per tap: a paste happens once per
//! dictation, and a fresh connection cannot carry state from an earlier
//! tap or a compositor restart.
//!
//! # The keymap
//!
//! [`KEYMAP`] is a static, self-contained keymap: three keys (`Control_L`,
//! `Shift_L`, `v`) and no `include`, so it compiles without the system xkb
//! data and does not depend on the user's layout — `v` is `v` on a
//! Russian or Greek layout too, and an app matching its paste shortcut by
//! keysym sees Ctrl+v. The modifiers are sent as a `modifiers` mask, not
//! as key presses; xkb fixes the real modifiers' bit positions (Shift = 0,
//! Lock = 1, Control = 2), which is what [`CONTROL`] and [`SHIFT`] are.
//!
//! # What the virtual keyboard does to the user's layout on Sway
//!
//! Researched in the Sway source (`sway/input/keyboard.c`) and wlroots'
//! `wlr_seat_set_keyboard`, not observed on a live compositor:
//!
//! - Sway makes our keyboard the seat's active one on its first
//!   `modifiers` or `key` event; wlroots then sends every client our
//!   keymap and the focused one our modifiers. That is how the focused app
//!   reads our keycode as `v`.
//! - When the keyboard is destroyed while active, `sway_keyboard_destroy`
//!   hands the seat to another keyboard right away
//!   (`seat_find_other_keyboard`, "so that clients keep a keymap"), and
//!   `wlr_seat_set_keyboard` resends that keyboard's keymap **and**
//!   modifiers, including its layout group. So the user's layout is back
//!   at the destroy, not only at their next key press.
//! - Sway never adds a virtual keyboard to a keyboard group (fixed in
//!   2020, sway#5134: before that, a virtual keyboard's keymap replaced
//!   the layout of the physical keyboards grouped with it), and it skips
//!   layout configuration for virtual devices.
//! - The final `modifiers(0)` still matters: between our key release and
//!   the handover, and on a compositor without the handover, the focused
//!   app would otherwise believe Ctrl is held.
//! - A virtual keyboard appears in `swaymsg -t get_inputs` while it lives,
//!   without a `libinput` field; the language watcher follows only
//!   keyboards with one, so a paste never changes the dictation language.

use std::fs::File;
use std::io::{ErrorKind, Write};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_keyboard::{KeyState, KeymapFormat};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;

use super::poll::readable_before;
use crate::OsError;

/// The keymap the virtual keyboard types with. Its xkb keycodes are the
/// evdev codes [`KEY_V`], `KEY_LEFTCTRL` (29) and `KEY_LEFTSHIFT` (42)
/// plus 8, the xkb convention; `key` events carry the evdev code.
const KEYMAP: &str = r#"xkb_keymap {
    xkb_keycodes "vuho" {
        minimum = 8;
        maximum = 255;
        <LCTL> = 37;
        <LFSH> = 50;
        <AB04> = 55;
    };
    xkb_types "vuho" {
        type "ONE_LEVEL" {
            modifiers = none;
            level_name[Level1] = "Any";
        };
    };
    xkb_compat "vuho" {
        interpret Control_L { action = SetMods(modifiers = Control); };
        interpret Shift_L { action = SetMods(modifiers = Shift); };
    };
    xkb_symbols "vuho" {
        key <LCTL> { [ Control_L ] };
        key <LFSH> { [ Shift_L ] };
        key <AB04> { [ v ] };
        modifier_map Control { <LCTL> };
        modifier_map Shift { <LFSH> };
    };
};
"#;

/// The evdev code of the `v` key (`KEY_V`).
pub(super) const KEY_V: u32 = 47;

/// The Control bit of a `modifiers` mask.
pub(super) const CONTROL: u32 = 1 << 2;

/// The Shift bit of a `modifiers` mask.
pub(super) const SHIFT: u32 = 1 << 0;

/// How long one tap may take, connection to last reply. The compositor is
/// local and answers within milliseconds; a hung one fails the tap here.
const TAP_DEADLINE: Duration = Duration::from_secs(2);

/// One request on the virtual keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyEvent {
    /// The depressed-modifiers mask from now on.
    Modifiers(u32),
    /// The evdev key goes down.
    Press(u32),
    /// The evdev key goes up.
    Release(u32),
}

/// The events that tap `key` while `modifiers` are held, and then release
/// the modifiers.
pub(super) fn chord(key: u32, modifiers: u32) -> [KeyEvent; 4] {
    [
        KeyEvent::Modifiers(modifiers),
        KeyEvent::Press(key),
        KeyEvent::Release(key),
        KeyEvent::Modifiers(0),
    ]
}

/// Send `events` through a new virtual keyboard on the first seat.
///
/// # Errors
///
/// [`OsError::InjectionFailed`] when there is no Wayland connection, the
/// compositor has no seat or no `zwp_virtual_keyboard_manager_v1` (or
/// refuses it with a protocol error), or does not answer within
/// [`TAP_DEADLINE`].
pub(super) fn tap(events: &[KeyEvent]) -> Result<(), OsError> {
    let deadline = Instant::now() + TAP_DEADLINE;
    let connection = Connection::connect_to_env().map_err(failed("connecting to Wayland"))?;
    let mut queue = connection.new_event_queue();
    let handle = queue.handle();
    let mut globals = Globals::default();
    connection.display().get_registry(&handle, ());
    roundtrip(&connection, &mut queue, &mut globals, deadline)?;
    let keyboard = globals.create_keyboard(&handle)?;
    let keymap = keymap_file()?;
    keyboard.keymap(KeymapFormat::XkbV1.into(), keymap.file.as_fd(), keymap.size);
    let time = monotonic_ms()?;
    for event in events {
        send(&keyboard, time, *event);
    }
    keyboard.destroy();
    roundtrip(&connection, &mut queue, &mut globals, deadline)
}

fn send(keyboard: &ZwpVirtualKeyboardV1, time: u32, event: KeyEvent) {
    match event {
        KeyEvent::Modifiers(depressed) => keyboard.modifiers(depressed, 0, 0, 0),
        KeyEvent::Press(key) => keyboard.key(time, key, KeyState::Pressed.into()),
        KeyEvent::Release(key) => keyboard.key(time, key, KeyState::Released.into()),
    }
}

/// The globals a tap binds, and whether the pending roundtrip is done.
#[derive(Default)]
struct Globals {
    seat: Option<WlSeat>,
    manager: Option<ZwpVirtualKeyboardManagerV1>,
    synced: bool,
}

impl Globals {
    fn create_keyboard(&self, handle: &QueueHandle<Self>) -> Result<ZwpVirtualKeyboardV1, OsError> {
        let missing =
            |what: &str| OsError::InjectionFailed(format!("the compositor has no {what}"));
        let seat = self.seat.as_ref().ok_or_else(|| missing("seat"))?;
        let manager = self.manager.as_ref().ok_or_else(|| {
            missing("virtual keyboard protocol (zwp_virtual_keyboard_manager_v1)")
        })?;
        Ok(manager.create_virtual_keyboard(seat, handle, ()))
    }
}

impl Dispatch<WlRegistry, ()> for Globals {
    fn event(
        globals: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name, interface, ..
        } = event
        else {
            return;
        };
        if interface == WlSeat::interface().name && globals.seat.is_none() {
            globals.seat = Some(registry.bind(name, 1, handle, ()));
        } else if interface == ZwpVirtualKeyboardManagerV1::interface().name {
            globals.manager = Some(registry.bind(name, 1, handle, ()));
        }
    }
}

impl Dispatch<WlCallback, ()> for Globals {
    fn event(
        globals: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            globals.synced = true;
        }
    }
}

delegate_noop!(Globals: ignore WlSeat);
delegate_noop!(Globals: ZwpVirtualKeyboardManagerV1);
delegate_noop!(Globals: ZwpVirtualKeyboardV1);

/// Send everything queued and wait until the compositor has processed it,
/// dispatching its replies — or fail at `deadline`. `EventQueue::roundtrip`
/// would wait without a bound.
fn roundtrip(
    connection: &Connection,
    queue: &mut EventQueue<Globals>,
    globals: &mut Globals,
    deadline: Instant,
) -> Result<(), OsError> {
    globals.synced = false;
    connection.display().sync(&queue.handle(), ());
    loop {
        queue
            .dispatch_pending(globals)
            .map_err(failed("dispatching"))?;
        if globals.synced {
            return Ok(());
        }
        queue.flush().map_err(failed("sending"))?;
        if let Some(guard) = queue.prepare_read() {
            let readable =
                readable_before(&guard.connection_fd(), deadline).map_err(failed("waiting"))?;
            if !readable {
                return Err(OsError::InjectionFailed(format!(
                    "virtual keyboard: the compositor did not answer within {TAP_DEADLINE:?}"
                )));
            }
            match guard.read() {
                Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
                read => {
                    read.map_err(failed("receiving"))?;
                }
            }
        }
    }
}

/// The keymap in a memory file, as the protocol passes it.
struct Keymap {
    file: File,
    /// The text's length plus its NUL terminator.
    size: u32,
}

fn keymap_file() -> Result<Keymap, OsError> {
    // SAFETY: the name is a NUL-terminated C string literal; the call has
    // no other preconditions.
    let fd = unsafe { libc::memfd_create(c"vuho-keymap".as_ptr(), libc::MFD_CLOEXEC) };
    if fd == -1 {
        return Err(failed("creating the keymap file")(
            std::io::Error::last_os_error(),
        ));
    }
    // SAFETY: `fd` was just returned by memfd_create, is valid, and is
    // owned by nothing else.
    let mut file = File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    let text = [KEYMAP.as_bytes(), b"\0"].concat();
    file.write_all(&text)
        .map_err(failed("writing the keymap file"))?;
    let size = u32::try_from(text.len()).map_err(failed("sizing the keymap"))?;
    Ok(Keymap { file, size })
}

/// `CLOCK_MONOTONIC` in milliseconds, wrapped to 32 bits as Wayland
/// timestamps are.
fn monotonic_ms() -> Result<u32, OsError> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `now` is a valid, writable timespec for the call's duration.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut now) } == -1 {
        return Err(failed("reading the clock")(std::io::Error::last_os_error()));
    }
    let ms = now.tv_sec.unsigned_abs() * 1000 + now.tv_nsec.unsigned_abs() / 1_000_000;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "Wayland timestamps are milliseconds modulo 2^32"
    )]
    let wrapped = ms as u32;
    Ok(wrapped)
}

/// An error mapper for `step` of a tap.
fn failed<E: std::fmt::Display>(step: &'static str) -> impl Fn(E) -> OsError {
    move |e| OsError::InjectionFailed(format!("virtual keyboard: {step}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chord_holds_the_modifiers_around_one_key_tap_then_releases_them() {
        assert_eq!(
            chord(KEY_V, CONTROL | SHIFT),
            [
                KeyEvent::Modifiers(CONTROL | SHIFT),
                KeyEvent::Press(KEY_V),
                KeyEvent::Release(KEY_V),
                KeyEvent::Modifiers(0),
            ]
        );
    }

    /// The xkb keycode is the evdev code plus 8; the keymap must bind the
    /// key the events send to `v`.
    #[test]
    fn the_keymap_types_v_on_the_key_the_events_send() {
        let binding = format!("<AB04> = {};", KEY_V + 8);
        assert!(KEYMAP.contains(&binding), "{binding} missing");
        assert!(KEYMAP.contains("key <AB04> { [ v ] };"));
    }

    #[test]
    fn the_keymap_includes_nothing_from_the_system() {
        assert!(!KEYMAP.contains("include"));
    }
}
