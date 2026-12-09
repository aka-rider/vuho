//! Waiting on a file descriptor with a deadline (`poll(2)`).

use std::io::ErrorKind;
use std::os::fd::{AsFd, AsRawFd};
use std::time::Instant;

/// Wait until `source` has data (or end of file) to read, or `deadline`
/// passes (`false`).
pub(super) fn readable_before(source: &impl AsFd, deadline: Instant) -> std::io::Result<bool> {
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
