//! Keyboard input language detection via macOS Text Input Services (TIS).
//!
//! # TIS is main-thread-only
//!
//! macOS asserts (`dispatch_assert_queue` inside `TSMGetInputSourceProperty…`)
//! that Text Input Services is used from the main thread — calling it from a
//! background thread is an uncatchable `SIGTRAP`, not an error. This module
//! makes that misuse unrepresentable: [`LanguageDetector::current_input_language`]
//! requires a [`MainThreadMarker`], and background consumers (the dictation
//! pipeline) read [`crate::cached_input_language`] instead — a cache refreshed
//! exclusively on the main thread by [`install_language_watcher`] (initial
//! read at startup + re-read on every input-source change notification).

use std::sync::OnceLock;

use objc2::MainThreadMarker;

use super::sys;
use crate::language::{map_bcp47_to_whisper, store_cached_language};

/// Detects the current keyboard input language via macOS TIS.
pub struct LanguageDetector;

impl LanguageDetector {
    /// Returns the current keyboard input language as a Whisper language code.
    ///
    /// Queries TIS for the current input source's primary language, then maps
    /// the BCP-47 tag to a Whisper code via [`map_bcp47_to_whisper`].
    ///
    /// # Spec
    ///
    /// "STT language always matches OS-native keyboard input method."
    ///
    /// If the detected language is unmapped or TIS is unavailable
    /// (CI, headless), returns `Err(OsError::LanguageDetection)` so the
    /// caller can fall back to engine auto-detect (ADR-009).
    ///
    /// # Errors
    ///
    /// Returns `OsError::LanguageDetection` if the input source cannot be
    /// queried or the language is unmapped.
    pub fn current_input_language(_mtm: MainThreadMarker) -> Result<String, crate::OsError> {
        // The marker is the whole point: TIS traps (uncatchable SIGTRAP via
        // dispatch_assert_queue) when called off the main thread.
        let tag = sys::tis_current_language().ok_or(crate::OsError::LanguageDetection)?;
        let whisper_code = map_bcp47_to_whisper(&tag).ok_or(crate::OsError::LanguageDetection)?;
        Ok(whisper_code.to_string())
    }
}

/// Re-read TIS (main thread) and store the result in the shared language
/// cache [`crate::cached_input_language`] reads.
fn refresh_cached_language(mtm: MainThreadMarker) {
    let lang = LanguageDetector::current_input_language(mtm).ok();
    log::info!("language watcher: keyboard language = {lang:?}");
    store_cached_language(lang);
}

/// The retained observer object returned by `addObserverForName:…`. Held
/// only so the observation lives as long as the app (stored in
/// [`OBSERVER`]) — never read again after construction.
struct ObserverToken(#[allow(dead_code)] objc2::rc::Retained<objc2::runtime::AnyObject>);
// SAFETY: the token is write-once, never read, never sent across threads
// for use — it exists purely to pin the observer registration alive.
unsafe impl Send for ObserverToken {}
unsafe impl Sync for ObserverToken {}

/// App-scoped observer-token storage for [`install_language_watcher`] — see
/// that function's doc for why this is a static (CONSTITUTION rule 3).
static OBSERVER: OnceLock<ObserverToken> = OnceLock::new();

/// Register the `NSDistributedNotificationCenter` observer for TIS's
/// `kTISNotifySelectedKeyboardInputSourceChanged` notification, re-reading
/// and caching the language on every fire. Returns the retained token the
/// caller must keep alive for the app's lifetime.
///
/// Split out of [`install_language_watcher`] purely to keep that function
/// under the line budget (CONSTITUTION rule 28): this half owns the actual
/// objc2 block/observer construction; the other half owns the app-scoped,
/// install-once-only policy around it.
fn register_input_source_observer(mtm: MainThreadMarker) -> ObserverToken {
    use block2::RcBlock;
    use objc2_foundation::{
        NSDistributedNotificationCenter, NSNotification, NSOperationQueue, NSString,
    };

    // TIS posts this on input-source switches (the constant
    // kTISNotifySelectedKeyboardInputSourceChanged).
    let name = NSString::from_str("com.apple.Carbon.TISNotifySelectedKeyboardInputSourceChanged");
    let block = RcBlock::new(move |_notif: std::ptr::NonNull<NSNotification>| {
        // Delivered on the main queue (passed below) — the marker is
        // genuinely available here, not assumed.
        if let Some(mtm) = MainThreadMarker::new() {
            refresh_cached_language(mtm);
        }
    });
    let center = NSDistributedNotificationCenter::defaultCenter();
    let _ = mtm; // marker consumed by the initial refresh; queue getter needs none
    let queue = NSOperationQueue::mainQueue();
    // SAFETY: `block` is retained for the duration of this call and handed
    // to AppKit, which itself retains it as part of registering the
    // observer — the block does not need to outlive this call on its own.
    let token = unsafe {
        center.addObserverForName_object_queue_usingBlock(Some(&name), None, Some(&queue), &block)
    };
    ObserverToken(token.into())
}

/// Install the app-scoped keyboard-language watcher. Main thread only.
///
/// Reads the current language immediately, then re-reads on every
/// `kTISNotifySelectedKeyboardInputSourceChanged` distributed notification
/// (delivered on the main queue, satisfying TIS's main-thread assertion —
/// see `register_input_source_observer` for that half). The observer
/// token lives for the app's lifetime (stored in `OBSERVER` — the
/// watcher is app-scoped by design, like the engine; CONSTITUTION rule 3).
/// Calling more than once is a logged no-op.
pub fn install_language_watcher(mtm: MainThreadMarker) {
    refresh_cached_language(mtm);

    if OBSERVER.set(register_input_source_observer(mtm)).is_err() {
        log::warn!("language watcher: already installed — ignoring duplicate install");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detector_returns_valid_code_or_falls_back() {
        let Some(mtm) = objc2::MainThreadMarker::new() else {
            eprintln!("skipping: not on the main thread (TIS is main-thread-only)");
            return;
        };
        if let Ok(lang) = LanguageDetector::current_input_language(mtm) {
            assert_eq!(lang.len(), 2);
        }
    }
}
