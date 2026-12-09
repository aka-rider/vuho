//! Clipboard write over the Wayland data-control protocol (wl-clipboard-rs).
//!
//! `wl_clipboard_rs::copy` spawns a thread that keeps serving the text until
//! another client takes the clipboard over, so the text stays pasteable for
//! as long as Vuho runs. But `copy` returns before its `set_selection`
//! request is even flushed to the compositor (the serving thread flushes
//! it), so a paste keystroke sent right after could reach the focused app
//! while the old clipboard is still current. [`copy_to_clipboard`]
//! therefore returns only once pasting from the clipboard yields `text` —
//! an observed event, not a delay.
//!
//! Why the pasted text and nothing narrower: it is exactly the property the
//! paste keystroke needs. A clipboard manager that re-offers the selection
//! as its own (`wl-clip-persist`, `clipman`) still yields `text`, and an old
//! clipboard that already held `text` pastes the same thing. A marker MIME
//! type unique to the copy would fail on the first and stay on the user's
//! clipboard (and in clipboard history) after the paste.

use std::io::{ErrorKind, Read};
use std::os::fd::{AsFd, AsRawFd};
use std::time::{Duration, Instant};

use wl_clipboard_rs::copy::{MimeType, Options, Source};
use wl_clipboard_rs::paste::{self, ClipboardType, Seat};

use crate::OsError;

/// How long the compositor may take to publish the new clipboard. The
/// serving thread flushes within microseconds, so the first or second
/// paste normally yields the text already.
const PUBLISH_DEADLINE: Duration = Duration::from_millis(500);

/// How long one paste may wait for the clipboard's owner to send its data.
/// The old owner may be a hung client; bounding each attempt keeps it from
/// using up [`PUBLISH_DEADLINE`] before our offer has a chance to replace it.
const PASTE_ATTEMPT_TIMEOUT: Duration = Duration::from_millis(100);

/// Put `text` on the clipboard and wait until pasting yields it.
///
/// # Errors
///
/// [`OsError::ClipboardWrite`] when there is no Wayland connection or the
/// compositor lacks data-control, or when pasting does not yield `text`
/// within [`PUBLISH_DEADLINE`].
pub(super) fn copy_to_clipboard(text: &str) -> Result<(), OsError> {
    Options::new()
        .copy(Source::Bytes(text.as_bytes().into()), MimeType::Text)
        .map_err(|e| OsError::ClipboardWrite(e.to_string()))?;
    wait_until_pasteable(text.as_bytes(), Instant::now() + PUBLISH_DEADLINE)
}

/// Return once pasting the clipboard as text yields `text`, polling until
/// `deadline`. Each poll is a Wayland roundtrip plus a pipe transfer, which
/// is what paces the loop.
fn wait_until_pasteable(text: &[u8], deadline: Instant) -> Result<(), OsError> {
    let mut last_seen = String::from("nothing yet");
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(OsError::ClipboardWrite(format!(
                "pasting did not yield the new text within {PUBLISH_DEADLINE:?} \
                 (last attempt: {last_seen})"
            )));
        }
        let attempt_deadline = deadline.min(now + PASTE_ATTEMPT_TIMEOUT);
        match pasted_text(text.len() + 1, attempt_deadline) {
            Ok(pasted) if pasted == text => return Ok(()),
            Ok(_) => last_seen = "other text".into(),
            Err(Pasted::NotText(e)) => last_seen = e.to_string(),
            Err(Pasted::TimedOut) => last_seen = "the clipboard owner did not answer".into(),
            Err(Pasted::Failed(e)) => return Err(OsError::ClipboardWrite(e)),
        }
    }
}

/// Why one paste attempt did not yield text.
enum Pasted {
    /// The clipboard is empty or holds no text: the old clipboard, until
    /// the compositor publishes our offer.
    NotText(paste::Error),
    /// The clipboard's owner did not send its data before the deadline.
    TimedOut,
    /// Pasting cannot work at all.
    Failed(String),
}

/// Paste the clipboard as text, reading at most `limit` bytes of it.
fn pasted_text(limit: usize, deadline: Instant) -> Result<Vec<u8>, Pasted> {
    let (pipe, _mime) = match paste::get_contents(
        ClipboardType::Regular,
        Seat::Unspecified,
        paste::MimeType::Text,
    ) {
        Ok(contents) => contents,
        Err(e @ (paste::Error::ClipboardEmpty | paste::Error::NoMimeType)) => {
            return Err(Pasted::NotText(e));
        }
        Err(e) => return Err(Pasted::Failed(e.to_string())),
    };
    match read_until(pipe, limit, deadline) {
        Ok(Some(bytes)) => Ok(bytes),
        Ok(None) => Err(Pasted::TimedOut),
        Err(e) => Err(Pasted::Failed(format!("reading the clipboard: {e}"))),
    }
}

/// Read `source` to its end or to `limit` bytes, whichever comes first;
/// `None` when `deadline` passes first. Dropping `source` early is how a
/// paste reader declines the rest of the data.
fn read_until(
    mut source: impl Read + AsFd,
    limit: usize,
    deadline: Instant,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    while bytes.len() < limit {
        if !readable_before(&source, deadline)? {
            return Ok(None);
        }
        match source.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => bytes.extend_from_slice(&chunk[..read]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    bytes.truncate(limit);
    Ok(Some(bytes))
}

/// Wait until `source` has data (or end of file) to read, or `deadline`
/// passes (`false`).
fn readable_before(source: &impl AsFd, deadline: Instant) -> std::io::Result<bool> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let timeout_ms = libc::c_int::try_from(remaining.as_millis()).unwrap_or(libc::c_int::MAX);
    let mut poll_fd = libc::pollfd {
        fd: source.as_fd().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: `poll_fd` is one valid, initialized `pollfd` for the call's
    // duration, and `nfds` says there is exactly one. The descriptor is
    // borrowed from `source`, which outlives the call.
    let ready = unsafe { libc::poll(&raw mut poll_fd, 1, timeout_ms) };
    match ready {
        -1 if std::io::Error::last_os_error().kind() == ErrorKind::Interrupted => {
            readable_before(source, deadline)
        }
        -1 => Err(std::io::Error::last_os_error()),
        0 => Ok(false),
        _ => Ok(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Bounds only a failing test; a passing one returns at once.
    fn generous() -> Instant {
        Instant::now() + Duration::from_secs(10)
    }

    #[test]
    fn the_whole_text_is_read_when_the_writer_finishes() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"lizard").unwrap();
        drop(writer);
        assert_eq!(
            read_until(reader, 7, generous()).unwrap(),
            Some(b"lizard".to_vec())
        );
    }

    #[test]
    fn reading_stops_at_the_limit_even_while_the_writer_continues() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(&[b'x'; 10_000]).unwrap();
        assert_eq!(
            read_until(reader, 7, generous()).unwrap(),
            Some(vec![b'x'; 7])
        );
    }

    #[test]
    fn a_silent_writer_times_out() {
        let (reader, _silent_writer) = std::io::pipe().unwrap();
        let deadline = Instant::now() + Duration::from_millis(10);
        assert_eq!(read_until(reader, 7, deadline).unwrap(), None);
    }

    #[test]
    fn a_passed_deadline_times_out_without_waiting() {
        let (reader, _silent_writer) = std::io::pipe().unwrap();
        assert_eq!(read_until(reader, 7, Instant::now()).unwrap(), None);
    }

    #[test]
    fn empty_text_is_read_as_empty() {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(writer);
        assert_eq!(read_until(reader, 1, generous()).unwrap(), Some(Vec::new()));
    }
}
