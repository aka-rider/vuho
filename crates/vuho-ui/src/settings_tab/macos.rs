//! The Settings tab's macOS rows (ARCHITECTURE.md ADR-016, ADR-021): the
//! permission rows (the launch gate lives here) and the hotkey preset
//! dropdown, which live-rebinds the `CGEventTap` listener.

use std::cell::RefCell;
use std::rc::Rc;

use crossbeam_channel::Sender;
use gpui::{div, prelude::*, px, Context, Div, IntoElement};
use vuho_domain::DictationCommand;
use vuho_os_integration::HotkeyListener;
use vuho_settings::HotkeySetting;

use super::{model_status_line, Dropdown, SettingsTab};
use crate::app_status::HotkeyState;
use crate::controls;
use crate::macos::hotkey_presets;
use crate::macos::permission::{relaunch, Access, Permission};
use crate::macos::permissions::{self, open_url};
use crate::theme;

/// A live, production-only hotkey listener + the command sender
/// `HotkeyListener::start` requires — paired 1:1 by construction (F22).
/// Before this type existed, the listener and its sender were two
/// independently-`Option`al fields on [`SettingsTab`], which allowed a
/// half-set state (a listener with no sender, or vice versa) that nothing
/// ever legitimately produced — this makes that state unrepresentable.
#[derive(Clone)]
pub(super) struct LiveHotkey {
    listener: Rc<RefCell<HotkeyListener>>,
    cmd_tx: Sender<DictationCommand>,
}

impl SettingsTab {
    /// The macOS rows, in order: permissions, microphone, hotkey.
    pub(super) fn append_os_rows(
        &self,
        column: Div,
        microphone: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (hotkey_state, permissions_missing, launch_blocked) = {
            let status = self.status.read(cx);
            (
                status.hotkey.clone(),
                status.permissions_missing.clone(),
                status.launch_blocked,
            )
        };
        column
            .child(render_permissions_section(
                &permissions_missing,
                launch_blocked,
                &hotkey_state,
                cx,
            ))
            .child(self.render_mic_row(microphone, cx))
            .child(self.render_hotkey_row(&hotkey_state, cx))
    }

    /// Connect a just-started production hotkey listener into this tab —
    /// called once by `macos::app::run_with_panel`, right after
    /// `start_hotkey` succeeds, so the hotkey dropdown can live-rebind it.
    /// Never called on the permissions/relaunch-blocked startup path
    /// (`macos::app::run_gate_blocked`) — `hotkey`/`cmd_tx` simply stay `None`
    /// there, and [`Self::select_hotkey`] persists the choice without
    /// rebinding anything.
    pub(crate) fn connect_hotkey(
        &mut self,
        listener: Rc<RefCell<HotkeyListener>>,
        cmd_tx: Sender<DictationCommand>,
    ) {
        self.hotkey = Some(LiveHotkey { listener, cmd_tx });
    }

    /// Persist the chosen hotkey preset, close the dropdown, and — when a
    /// live listener was injected (production mode) — rebind it: `stop()`
    /// then `start()` with the new config, prompting for Accessibility on
    /// failure (`permissions::prompt_accessibility` is self-deferring, so no
    /// deferral wrapper is needed here). Either way, the resulting
    /// `HotkeyState` is written back into the shared `StatusModel` so the
    /// tray/panel and this tab agree on whether the hotkey is actually
    /// listening.
    fn select_hotkey(&mut self, preset: HotkeySetting, cx: &mut Context<Self>) {
        self.open = None;

        if let Err(e) = self.settings.update(|s| s.hotkey = preset) {
            log::warn!("settings_tab: failed to save hotkey setting: {e}");
        }

        // Gate mode (no live listener injected): persist only, nothing to
        // rebind or report back to `StatusModel`.
        let Some(live) = self.hotkey.clone() else {
            cx.notify();
            return;
        };

        let start_result = {
            let mut listener = live.listener.borrow_mut();
            listener.stop();
            listener.start(&live.cmd_tx, hotkey_presets::to_hotkey_config(preset))
        };

        let new_state = match start_result {
            Ok(()) => HotkeyState::Active(preset),
            Err(e) => {
                log::warn!("settings_tab: hotkey rebind failed: {e}");
                permissions::prompt_accessibility();
                HotkeyState::Failed {
                    trigger: preset,
                    reason: e.to_string().into(),
                }
            }
        };
        self.status.update(cx, |model, cx| {
            model.hotkey = new_state;
            cx.notify();
        });
        cx.notify();
    }

    /// The hotkey row: label + dropdown over every [`HotkeySetting`] preset,
    /// plus a persistent error row while the configured preset failed to
    /// bind (`HotkeyState::Failed`).
    fn render_hotkey_row(
        &self,
        hotkey_state: &HotkeyState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut column = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(theme::section_label("Hotkey"))
            .child(controls::dropdown_button(
                hotkey_label(hotkey_state),
                theme::TEXT_PRIMARY,
                "settings-tab-hotkey-dropdown",
                cx.listener(|view, _event, _window, cx| {
                    view.toggle_dropdown(Dropdown::Hotkey);
                    cx.notify();
                }),
            ));

        if self.open == Some(Dropdown::Hotkey) {
            let mut options = controls::dropdown_option_list();
            for (ix, preset) in HotkeySetting::ALL.into_iter().enumerate() {
                options = options.child(controls::dropdown_option(
                    preset.label(),
                    theme::TEXT_PRIMARY,
                    ("settings-tab-hotkey-opt", ix),
                    cx.listener(move |view, _event, _window, cx| {
                        view.select_hotkey(preset, cx);
                    }),
                ));
            }
            column = column.child(options);
        }

        if matches!(hotkey_state, HotkeyState::Failed { .. }) {
            column = column.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(model_status_line(
                        format!(
                            "Hotkey inactive — Vuho can't listen for {}. Re-grant \
                             Accessibility, then relaunch.",
                            hotkey_label(hotkey_state)
                        ),
                        theme::ERROR_RED,
                    ))
                    .child(controls::action_button(
                        "Relaunch Vuho",
                        "settings-tab-hotkey-relaunch",
                        theme::OK_GREEN,
                        cx.listener(|_view, _event, _window, _cx| relaunch()),
                    )),
            );
        }

        column
    }
}

/// The label to show for a hotkey state — the preset it carries either way,
/// whether currently active or failed to bind (both need a label to render).
#[must_use]
fn hotkey_label(state: &HotkeyState) -> &'static str {
    match state {
        HotkeyState::Active(preset)
        | HotkeyState::Failed {
            trigger: preset, ..
        } => preset.label(),
    }
}

/// One permission row's rendered shape, derived purely from its live
/// [`Access`] plus two booleans the caller already knows: whether this row
/// is Accessibility (the one permission with a relaunch-after-grant wrinkle)
/// and whether the configured hotkey currently fails to bind. Free-standing
/// and pure so it's unit-testable without GPUI or real TCC state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowKind {
    /// Granted, nothing else to say.
    Granted,
    /// Accessibility specifically: granted, but the hotkey still failed to
    /// bind (a grant made *after* the failed `start()` needs a relaunch to
    /// take effect for a `CGEventTap`, not just a re-select in this UI).
    GrantedNeedsRelaunch,
    /// Never asked — the native one-click prompt will work.
    Promptable,
    /// Already answered no (or MDM-restricted) — only System Settings can
    /// change it now.
    Denied,
}

#[must_use]
fn permission_row_kind(access: Access, is_accessibility: bool, hotkey_failed: bool) -> RowKind {
    match access {
        Access::Granted if is_accessibility && hotkey_failed => RowKind::GrantedNeedsRelaunch,
        Access::Granted => RowKind::Granted,
        Access::Promptable => RowKind::Promptable,
        Access::Denied => RowKind::Denied,
    }
}

/// The Permissions section: a compact "all granted" row, or one row per
/// [`Permission::ALL`] plus (independently) the launch-blocked relaunch card
/// — see this module's doc comment on why those two conditions don't
/// exclude each other.
///
/// `permissions_missing` carries each non-granted permission's live
/// [`Access`] (F6) — every row below renders purely from it (falling back to
/// [`Access::Granted`] for a permission not present in the list), never a
/// fresh [`Permission::access`] call at render time, which used to race
/// `panel::start_permissions_poll`'s own 500 ms tick (the collapsed header
/// could disagree with a row for up to that long).
fn render_permissions_section(
    permissions_missing: &[(Permission, Access)],
    launch_blocked: bool,
    hotkey: &HotkeyState,
    cx: &mut Context<SettingsTab>,
) -> impl IntoElement {
    let mut card = theme::section_card()
        .flex()
        .flex_col()
        .gap_2()
        .child(theme::section_label("Permissions"));

    if permissions_missing.is_empty() && !launch_blocked {
        card = card.child(render_all_granted_row());
    } else {
        let hotkey_failed = matches!(hotkey, HotkeyState::Failed { .. });
        for permission in Permission::ALL {
            let access = permission_access(permissions_missing, permission);
            card = card.child(render_permission_row(permission, access, hotkey_failed, cx));
        }
    }

    if launch_blocked && permissions_missing.is_empty() {
        card = card.child(render_relaunch_gate_row(cx));
    }

    card
}

/// `permission`'s [`Access`] as carried by `permissions_missing` (F6), or
/// [`Access::Granted`] when it's absent from that list — every permission
/// not currently missing is, definitionally, granted.
#[must_use]
fn permission_access(
    permissions_missing: &[(Permission, Access)],
    permission: Permission,
) -> Access {
    permissions_missing
        .iter()
        .find_map(|&(p, access)| (p == permission).then_some(access))
        .unwrap_or(Access::Granted)
}

/// The compact "everything's fine" permissions row: a green check + one line
/// of text, no buttons.
fn render_all_granted_row() -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().text_color(theme::OK_GREEN).child("✓"))
        .child(model_status_line(
            "All permissions granted",
            theme::TEXT_SECONDARY,
        ))
}

/// One permission row: label, description, an Accessibility-only relaunch
/// note, and an action driven by [`permission_row_kind`]. `access` is the
/// caller's already-derived [`Access`] (F6) — this function never calls
/// [`Permission::access`] itself.
fn render_permission_row(
    permission: Permission,
    access: Access,
    hotkey_failed: bool,
    cx: &mut Context<SettingsTab>,
) -> impl IntoElement {
    let is_accessibility = matches!(permission, Permission::Accessibility);
    let kind = permission_row_kind(access, is_accessibility, hotkey_failed);

    let row = render_permission_row_header(permission, access, is_accessibility);
    append_permission_action(row, permission, kind, cx)
}

/// One permission row's header: label, description, and — for
/// Accessibility specifically, while not yet granted — the relaunch-after-
/// granting note. Split out of [`render_permission_row`] to keep it under
/// the 40-line render-helper limit (CONSTITUTION rule 28).
fn render_permission_row_header(
    permission: Permission,
    access: Access,
    is_accessibility: bool,
) -> Div {
    let mut row = div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(theme::TEXT_MD))
                .text_color(theme::TEXT_PRIMARY)
                .child(permission.label()),
        )
        .child(model_status_line(
            permission.description(),
            theme::TEXT_TERTIARY,
        ));

    if is_accessibility && access != Access::Granted {
        row = row.child(model_status_line(
            "Vuho must be relaunched after granting.",
            theme::TEXT_TERTIARY,
        ));
    }
    row
}

/// Append the [`RowKind`]-driven action (✓ Granted / relaunch button /
/// Allow button / Open System Settings button) to a permission row's
/// header. Split out of [`render_permission_row`] (CONSTITUTION rule 28).
fn append_permission_action(
    row: Div,
    permission: Permission,
    kind: RowKind,
    cx: &mut Context<SettingsTab>,
) -> Div {
    match kind {
        RowKind::Granted => row.child(model_status_line("✓ Granted", theme::OK_GREEN)),
        RowKind::GrantedNeedsRelaunch => row
            .child(model_status_line(
                "Granted — relaunch required",
                theme::WARN_AMBER,
            ))
            .child(controls::action_button(
                "Relaunch Vuho",
                ("settings-tab-permission-relaunch", permission as usize),
                theme::OK_GREEN,
                cx.listener(|_view, _event, _window, _cx| relaunch()),
            )),
        RowKind::Promptable => row.child(controls::action_button(
            format!("Allow {}", permission.label()),
            ("settings-tab-permission-allow", permission as usize),
            theme::ACCENT,
            cx.listener(move |_view, _event, _window, _cx| permission.request()),
        )),
        RowKind::Denied => row
            .child(model_status_line("Access denied", theme::ERROR_RED))
            .child(controls::action_button(
                "Open System Settings",
                ("settings-tab-permission-settings", permission as usize),
                theme::ACCENT,
                cx.listener(move |_view, _event, _window, _cx| {
                    open_url(permission.settings_url());
                }),
            )),
    }
}

/// The launch-blocked relaunch card: shown whenever every permission is
/// granted but the process itself still needs a relaunch (a TCC grant is a
/// process-identity fact) — never auto-hidden by anything else in this
/// section.
fn render_relaunch_gate_row(cx: &mut Context<SettingsTab>) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(theme::RADIUS_CARD))
        .bg(theme::FILL_SELECTED)
        .child(model_status_line(
            "All permissions granted — relaunch Vuho to finish setup.",
            theme::TEXT_PRIMARY,
        ))
        .child(controls::action_button(
            "Relaunch Vuho",
            "settings-tab-relaunch-gate",
            theme::OK_GREEN,
            cx.listener(|_view, _event, _window, _cx| relaunch()),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── permission_row_kind ──────────────────────────────────────────────

    #[test]
    fn granted_non_accessibility_is_granted() {
        assert_eq!(
            permission_row_kind(Access::Granted, false, true),
            RowKind::Granted
        );
    }

    #[test]
    fn granted_accessibility_with_working_hotkey_is_granted() {
        assert_eq!(
            permission_row_kind(Access::Granted, true, false),
            RowKind::Granted
        );
    }

    #[test]
    fn granted_accessibility_with_failed_hotkey_needs_relaunch() {
        assert_eq!(
            permission_row_kind(Access::Granted, true, true),
            RowKind::GrantedNeedsRelaunch
        );
    }

    #[test]
    fn hotkey_failed_only_matters_for_accessibility() {
        // A non-Accessibility permission never surfaces the relaunch state,
        // even if the hotkey happens to be failed for an unrelated reason.
        assert_eq!(
            permission_row_kind(Access::Granted, false, true),
            RowKind::Granted
        );
    }

    #[test]
    fn promptable_is_promptable_regardless_of_accessibility_or_hotkey() {
        for is_accessibility in [false, true] {
            for hotkey_failed in [false, true] {
                assert_eq!(
                    permission_row_kind(Access::Promptable, is_accessibility, hotkey_failed),
                    RowKind::Promptable
                );
            }
        }
    }

    #[test]
    fn denied_is_denied_regardless_of_accessibility_or_hotkey() {
        for is_accessibility in [false, true] {
            for hotkey_failed in [false, true] {
                assert_eq!(
                    permission_row_kind(Access::Denied, is_accessibility, hotkey_failed),
                    RowKind::Denied
                );
            }
        }
    }

    // ── hotkey_label ─────────────────────────────────────────────────────

    #[test]
    fn hotkey_label_reads_the_carried_preset_either_way() {
        assert_eq!(
            hotkey_label(&HotkeyState::Active(HotkeySetting::CapsLock)),
            HotkeySetting::CapsLock.label()
        );
        assert_eq!(
            hotkey_label(&HotkeyState::Failed {
                trigger: HotkeySetting::OptionSpace,
                reason: "lizard".into(),
            }),
            HotkeySetting::OptionSpace.label()
        );
    }
}
