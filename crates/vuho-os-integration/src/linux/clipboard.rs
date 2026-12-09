//! Clipboard write over the Wayland data-control protocol (wl-clipboard-rs).
//!
//! `wl_clipboard_rs::copy` spawns a thread that keeps serving the text until
//! another client takes the clipboard over, so the text stays pasteable for
//! as long as Vuho runs. But `copy` returns before its `set_selection`
//! request is even flushed to the compositor (the serving thread flushes
//! it), so a paste keystroke sent right after could reach the focused app
//! while the old clipboard is still current. [`copy_to_clipboard`]
//! therefore also offers a MIME type unique to this copy and returns only
//! once the compositor advertises it — an observed event, not a delay.

use std::sync::atomic::{AtomicU64, Ordering};

use wl_clipboard_rs::copy::{MimeSource, MimeType, Options, Source};
use wl_clipboard_rs::paste::{self, ClipboardType, Seat};

use crate::OsError;

/// How many times to ask the compositor for the current offer before
/// giving up. Each check is a full Wayland roundtrip on a fresh connection,
/// which is what paces the loop; the serving thread flushes within
/// microseconds, so the first or second check normally succeeds.
const OFFER_CHECKS: usize = 100;

/// Distinguishes this process's successive copies from each other.
static COPY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Put `text` on the clipboard and wait until the compositor publishes it.
///
/// # Errors
///
/// [`OsError::ClipboardWrite`] when there is no Wayland connection or the
/// compositor lacks data-control, or when the offer never appears.
pub(super) fn copy_to_clipboard(text: &str) -> Result<(), OsError> {
    let marker = format!(
        "application/x-vuho-copy-{}-{}",
        std::process::id(),
        COPY_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let sources = vec![
        // Text first: the automatically added plain-text MIME types fall back
        // to the first text source.
        MimeSource {
            source: Source::Bytes(text.as_bytes().into()),
            mime_type: MimeType::Text,
        },
        MimeSource {
            source: Source::Bytes(Box::default()),
            mime_type: MimeType::Specific(marker.clone()),
        },
    ];
    Options::new()
        .copy_multi(sources)
        .map_err(|e| OsError::ClipboardWrite(e.to_string()))?;
    wait_until_offered(&marker)
}

/// Return once the compositor's current clipboard offer includes `marker`.
fn wait_until_offered(marker: &str) -> Result<(), OsError> {
    for _ in 0..OFFER_CHECKS {
        match paste::get_mime_types(ClipboardType::Regular, Seat::Unspecified) {
            Ok(offered) if offered.contains(marker) => return Ok(()),
            Ok(_) | Err(paste::Error::ClipboardEmpty) => {}
            Err(e) => return Err(OsError::ClipboardWrite(e.to_string())),
        }
    }
    Err(OsError::ClipboardWrite(format!(
        "the compositor did not publish the new clipboard offer after {OFFER_CHECKS} checks"
    )))
}
