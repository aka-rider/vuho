//! Formatting helpers shared by [`crate::app_status::StatusModel`] and
//! [`crate::settings_tab::SettingsTab`].
//!
//! The permission data model that used to live here (ADR-016) is the OS's:
//! `crate::platform::{Permission, Access, missing_permissions}` — the three
//! TCC grants on macOS (`crate::macos::permission`), none on Linux. The
//! window that used to live here — the ADR-016 permission gate / ADR-020
//! readiness window — is gone (WP6, ARCHITECTURE.md ADR-021): its two jobs
//! are both the panel's Settings tab.

/// Bytes per megabyte for the model-size display ("474 MB") — decimal MB,
/// matching the figure used throughout `ARCHITECTURE.md`/`CLAUDE.md`, not a
/// binary MiB.
const BYTES_PER_MB: u64 = 1_000_000;

// ── Speech-model formatting helpers ────────────────────────────────────────

/// Format a byte count as a whole number of megabytes (decimal, "474 MB") —
/// readable, unlike the raw byte count `models.lock.json` stores.
pub(crate) fn format_mb(bytes: u64) -> String {
    format!("{} MB", (bytes + BYTES_PER_MB / 2) / BYTES_PER_MB)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_mb_rounds_to_the_nearest_megabyte() {
        assert_eq!(format_mb(474_000_000), "474 MB");
        assert_eq!(format_mb(496_210_831), "496 MB");
        assert_eq!(format_mb(0), "0 MB");
    }
}
