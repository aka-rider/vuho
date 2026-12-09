//! Sway IPC request connections whose replies are bounded in time.
//!
//! `swayipc` blocks on its socket without a timeout, so a hung compositor
//! would hang the caller — for [`super::inject_text`], the dictation
//! pipeline thread — forever. [`connect`] sets a read and write timeout on
//! the socket, which turns that hang into an error after
//! [`REPLY_TIMEOUT`]. Event subscriptions must not use it: an event stream
//! is quiet for as long as nothing happens.
//!
//! Residual risk: when neither `I3SOCK` nor `SWAYSOCK` is set,
//! `Connection::new` runs `sway --get-socketpath` and waits for it without
//! a bound. Sway sets `SWAYSOCK` for every client it starts.

use std::os::unix::net::UnixStream;
use std::time::Duration;

use swayipc::Connection;

/// How long one Sway request may take to write or to answer.
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

/// A request connection to Sway whose reads and writes fail after
/// [`REPLY_TIMEOUT`] instead of blocking forever.
pub(super) fn connect() -> Result<Connection, swayipc::Error> {
    bounded(Connection::new()?, REPLY_TIMEOUT)
}

/// `connection` with `timeout` on each read and write of its socket.
fn bounded(connection: Connection, timeout: Duration) -> Result<Connection, swayipc::Error> {
    let stream = UnixStream::from(connection);
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    Ok(Connection::from(stream))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_compositor_that_never_answers_is_an_error_not_a_hang() {
        let (ours, _silent_compositor) = UnixStream::pair().unwrap();
        let mut connection = bounded(Connection::from(ours), Duration::from_millis(10)).unwrap();
        assert!(connection.get_tree().is_err());
    }

    #[test]
    fn a_zero_timeout_is_refused() {
        let (ours, _peer) = UnixStream::pair().unwrap();
        assert!(bounded(Connection::from(ours), Duration::ZERO).is_err());
    }
}
