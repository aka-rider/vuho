//! `vuho --toggle`: the single running instance and the socket that
//! triggers it.
//!
//! Wayland has no global-hotkey protocol, so Sway binds a key to
//! `vuho --toggle` (ADR-024). That command connects to the running
//! instance's Unix socket, `vuho.sock`, and sends one `toggle` line; the
//! instance forwards it as [`DictationCommand::Toggle`] into the same
//! command channel the macOS hotkey feeds, then answers `ok`.
//!
//! Single instance: an `flock` on the sibling `vuho.lock` is the one guard.
//! Whoever holds it owns the socket path, so a `vuho.sock` found while
//! holding the lock is left over from a crashed instance and is replaced.
//! The kernel drops the lock when its holder exits, however it exits.

use std::ffi::OsString;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender, TryRecvError};
use vuho_domain::DictationCommand;

use crate::OsError;

/// The socket's file name inside the runtime directory.
const SOCKET_NAME: &str = "vuho.sock";
/// The single-instance lock's file name inside the runtime directory.
const LOCK_NAME: &str = "vuho.lock";
/// The variable naming the per-user runtime directory (XDG Base Directory).
const RUNTIME_DIR_VAR: &str = "XDG_RUNTIME_DIR";

/// The one request: toggle dictation.
const REQUEST_TOGGLE: &str = "toggle";
/// The reply to a request the instance carried out.
const REPLY_OK: &str = "ok";
/// Longest request or reply line read, in bytes; bounds what one
/// connection can make the other side buffer.
const MAX_LINE: u64 = 256;
/// How long either side waits for the other's line before giving up, so a
/// silent peer cannot block the accept thread or `vuho --toggle` forever.
const PEER_TIMEOUT: Duration = Duration::from_secs(2);
/// How long the accept thread waits before retrying after the process ran
/// out of file descriptors or memory; requests meanwhile queue in the
/// socket's backlog. The wait ends early on [`ToggleServer::stop`].
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(500);

/// The directory holding the toggle socket and lock: `$XDG_RUNTIME_DIR`.
///
/// # Errors
///
/// [`OsError::RuntimeDirUnset`] when the variable is unset, empty or not an
/// absolute path (the XDG spec says to ignore a relative one).
pub fn toggle_socket_dir() -> Result<PathBuf, OsError> {
    runtime_dir(std::env::var_os(RUNTIME_DIR_VAR))
}

fn runtime_dir(value: Option<OsString>) -> Result<PathBuf, OsError> {
    value
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .ok_or(OsError::RuntimeDirUnset)
}

fn io_error(context: String) -> impl FnOnce(std::io::Error) -> OsError {
    move |source| OsError::ToggleIo { context, source }
}

/// Holding the lock and the socket path. Dropping it removes the socket,
/// then releases the lock (field drop runs after `drop`).
struct Claim {
    socket_path: PathBuf,
    _lock: File,
}

impl Drop for Claim {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.socket_path) {
            if e.kind() != ErrorKind::NotFound {
                log::error!("toggle: cannot remove {}: {e}", self.socket_path.display());
            }
        }
    }
}

/// This process is the single Vuho instance and has bound the toggle
/// socket, but does not answer requests yet — see [`Self::serve`].
/// Connections made meanwhile wait in the socket's backlog.
pub struct ToggleInstance {
    listener: UnixListener,
    claim: Claim,
}

impl ToggleInstance {
    /// Become the single instance: lock `dir/vuho.lock`, replace any stale
    /// `dir/vuho.sock`, and bind it. Production passes
    /// [`toggle_socket_dir`]; tests pass a temporary directory.
    ///
    /// # Errors
    ///
    /// - [`OsError::AlreadyRunning`] — another instance holds the lock.
    /// - [`OsError::ToggleIo`] — the lock or socket file could not be
    ///   created, locked, removed or bound.
    pub fn claim(dir: &Path) -> Result<Self, OsError> {
        let lock_path = dir.join(LOCK_NAME);
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(io_error(format!("open {}", lock_path.display())))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(OsError::AlreadyRunning(lock_path)),
            Err(TryLockError::Error(e)) => {
                return Err(io_error(format!("lock {}", lock_path.display()))(e));
            }
        }
        let socket_path = dir.join(SOCKET_NAME);
        match std::fs::remove_file(&socket_path) {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                return Err(io_error(format!("remove stale {}", socket_path.display()))(
                    e,
                ));
            }
            _ => {}
        }
        let listener = UnixListener::bind(&socket_path)
            .map_err(io_error(format!("bind {}", socket_path.display())))?;
        let claim = Claim {
            socket_path,
            _lock: lock,
        };
        Ok(Self { listener, claim })
    }

    /// Start answering requests on the `vuho-toggle` thread, forwarding each
    /// `toggle` to `commands` as [`DictationCommand::Toggle`].
    ///
    /// The thread owns the listening socket, so when it exits — stopped, or
    /// failed (see [`ToggleServer::failures`]) — the socket closes and
    /// `vuho --toggle` gets [`OsError::NotRunning`] at once.
    ///
    /// # Errors
    ///
    /// [`OsError::ToggleIo`] if the thread cannot be spawned.
    pub fn serve(self, commands: &Sender<DictationCommand>) -> Result<ToggleServer, OsError> {
        let Self { listener, claim } = self;
        let (stop, stop_requested) = bounded::<Never>(0);
        let (failed, failures) = bounded(1);
        let commands = commands.clone();
        let context = format!("accept on {}", claim.socket_path.display());
        let worker = std::thread::Builder::new()
            .name("vuho-toggle".into())
            .spawn(move || {
                let served = accept_loop(&listener, &commands, &stop_requested, context);
                // Close the socket before reporting, so a client that reacts
                // to the report already gets `NotRunning`.
                drop(listener);
                if let Err(e) = served {
                    log::error!("toggle: no longer answering vuho --toggle: {e}");
                    if failed.send(e).is_err() {
                        log::debug!("toggle: nobody watches the failure channel any more");
                    }
                }
            })
            .map_err(io_error("spawn the vuho-toggle thread".into()))?;
        Ok(ToggleServer {
            running: Some(Running { stop, worker }),
            failures,
            claim,
        })
    }
}

/// Never sent: the stop signal is the sender's drop, which the thread sees
/// as a disconnect.
enum Never {}

/// The live `vuho-toggle` thread and the sender whose drop stops it.
struct Running {
    stop: Sender<Never>,
    worker: JoinHandle<()>,
}

/// The single instance, answering `vuho --toggle` requests on its own
/// thread until [`Self::stop`], drop, or a failure it reports on
/// [`Self::failures`].
///
/// After the thread exits, for whatever reason, the socket is closed and
/// requests get [`OsError::NotRunning`], but the server still holds the
/// lock and the socket path until dropped. It cannot be restarted (claim a
/// new [`ToggleInstance`] after dropping it).
pub struct ToggleServer {
    running: Option<Running>,
    failures: Receiver<OsError>,
    claim: Claim,
}

impl ToggleServer {
    /// Why the `vuho-toggle` thread stopped answering on its own:
    /// [`OsError::ToggleCommandsClosed`], or [`OsError::ToggleIo`] for an
    /// `accept` failure that retrying cannot fix. Receives at most one
    /// error, then disconnects once the thread has exited; a thread ended by
    /// [`Self::stop`] disconnects without sending. Clone it to select on it
    /// from another thread.
    #[must_use]
    pub fn failures(&self) -> &Receiver<OsError> {
        &self.failures
    }

    /// Stop answering requests and join the thread. Idempotent; also joins
    /// a thread that already exited on its own.
    pub fn stop(&mut self) {
        let Some(Running { stop, worker }) = self.running.take() else {
            return;
        };
        drop(stop);
        // `accept` blocks; one connection to our own socket wakes it, and
        // the thread then sees the stop. A refused connection means the
        // thread already closed the socket on its way out. Any other failure
        // (say, the socket file was deleted) leaves no way to wake it, and a
        // join could block forever.
        match UnixStream::connect(&self.claim.socket_path) {
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => {}
            Err(e) => {
                log::error!("toggle: cannot wake the vuho-toggle thread, leaving it detached: {e}");
                return;
            }
        }
        if worker.join().is_err() {
            log::error!("toggle: the vuho-toggle thread panicked");
        }
    }
}

impl Drop for ToggleServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Answer connections until stopped (`Ok`), the command channel closes, or
/// `accept` fails in a way retrying cannot fix.
fn accept_loop(
    listener: &UnixListener,
    commands: &Sender<DictationCommand>,
    stop: &Receiver<Never>,
    context: String,
) -> Result<(), OsError> {
    loop {
        let accepted = listener.accept();
        if stop_requested(stop) {
            return Ok(());
        }
        let e = match accepted {
            Ok((stream, _)) => match answer(&stream, commands) {
                Answered::Served => continue,
                Answered::CommandsClosed => return Err(OsError::ToggleCommandsClosed),
            },
            Err(e) => e,
        };
        match AcceptFailure::of(&e) {
            AcceptFailure::Connection => log::debug!("toggle: accept: {e}"),
            AcceptFailure::Resources => {
                log::warn!("toggle: accept: {e} — retrying in {ACCEPT_RETRY_DELAY:?}");
                if !matches!(
                    stop.recv_timeout(ACCEPT_RETRY_DELAY),
                    Err(RecvTimeoutError::Timeout)
                ) {
                    return Ok(());
                }
            }
            AcceptFailure::Fatal => return Err(io_error(context)(e)),
        }
    }
}

/// Whether [`ToggleServer::stop`] dropped the stop sender.
fn stop_requested(stop: &Receiver<Never>) -> bool {
    !matches!(stop.try_recv(), Err(TryRecvError::Empty))
}

/// How an `accept` error bears on the listener.
#[derive(Debug, PartialEq, Eq)]
enum AcceptFailure {
    /// One connection failed (aborted by its client, or a signal
    /// interrupted the call); accept the next one right away.
    Connection,
    /// The process or system is out of file descriptors or memory; this
    /// clears up once some are released, so retry after a pause.
    Resources,
    /// The listener itself is broken (bad descriptor, not a socket, …).
    Fatal,
}

impl AcceptFailure {
    fn of(error: &std::io::Error) -> Self {
        match error.raw_os_error() {
            Some(libc::ECONNABORTED | libc::EINTR | libc::EPROTO) => Self::Connection,
            Some(libc::EMFILE | libc::ENFILE | libc::ENOBUFS | libc::ENOMEM) => Self::Resources,
            _ => Self::Fatal,
        }
    }
}

/// What answering one connection did to the server.
enum Answered {
    /// The connection was dealt with; keep serving.
    Served,
    /// Nothing receives dictation commands any more; stop serving.
    CommandsClosed,
}

/// Read one request from `stream`, carry it out, write the reply. Problems
/// with this one connection are logged here and never stop the server.
fn answer(stream: &UnixStream, commands: &Sender<DictationCommand>) -> Answered {
    let request = match read_request(stream) {
        Ok(Some(request)) => request,
        Ok(None) => {
            log::debug!("toggle: a client hung up without sending a request");
            return Answered::Served;
        }
        Err(e) => {
            log::warn!("toggle: dropped a request: {e}");
            return Answered::Served;
        }
    };
    let (reply, answered) = carry_out(&request, commands);
    if let Err(e) = writeln!(&mut &*stream, "{reply}") {
        log::warn!("toggle: handled {request:?}, but the reply did not reach the client: {e}");
    }
    answered
}

/// The request line, or `None` when the client sent nothing at all.
fn read_request(stream: &UnixStream) -> std::io::Result<Option<String>> {
    stream.set_read_timeout(Some(PEER_TIMEOUT))?;
    stream.set_write_timeout(Some(PEER_TIMEOUT))?;
    read_line(stream)
}

/// Carry out `request`: the reply line and what it did to the server.
fn carry_out(request: &str, commands: &Sender<DictationCommand>) -> (String, Answered) {
    match request {
        REQUEST_TOGGLE => match commands.send(DictationCommand::Toggle) {
            Ok(()) => (REPLY_OK.to_owned(), Answered::Served),
            Err(_) => (
                "dictation is not running".to_owned(),
                Answered::CommandsClosed,
            ),
        },
        other => (format!("unknown request {other:?}"), Answered::Served),
    }
}

/// One line from `stream`, without its newline; at most [`MAX_LINE`] bytes.
/// `None` when the peer closed before sending a single byte.
fn read_line(stream: &UnixStream) -> std::io::Result<Option<String>> {
    let mut line = String::new();
    let read = BufReader::new(stream.take(MAX_LINE)).read_line(&mut line)?;
    Ok((read > 0).then(|| line.trim_end_matches('\n').to_owned()))
}

/// Ask the instance whose socket lives in `dir` to toggle dictation, and
/// wait for its answer. Production passes [`toggle_socket_dir`].
///
/// # Errors
///
/// - [`OsError::NotRunning`] — no instance is listening (no socket, or a
///   stale one).
/// - [`OsError::ToggleRejected`] — the instance answered with an error, or
///   hung up without answering.
/// - [`OsError::ToggleIo`] — connecting, writing or reading failed
///   otherwise (including [`PEER_TIMEOUT`] passing without an answer).
pub fn send_toggle(dir: &Path) -> Result<(), OsError> {
    let path = dir.join(SOCKET_NAME);
    let stream = match UnixStream::connect(&path) {
        Ok(stream) => stream,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
            return Err(OsError::NotRunning(path));
        }
        Err(e) => return Err(io_error(format!("connect {}", path.display()))(e)),
    };
    let context = || format!("talk to {}", path.display());
    stream
        .set_read_timeout(Some(PEER_TIMEOUT))
        .and_then(|()| stream.set_write_timeout(Some(PEER_TIMEOUT)))
        .and_then(|()| writeln!(&mut &stream, "{REQUEST_TOGGLE}"))
        .map_err(io_error(context()))?;
    match read_line(&stream).map_err(io_error(context()))? {
        Some(reply) if reply == REPLY_OK => Ok(()),
        Some(reply) => Err(OsError::ToggleRejected(reply)),
        None => Err(OsError::ToggleRejected("hung up without answering".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::{unbounded, Receiver};

    /// How long a test waits for the forwarded command; generous, because
    /// it only bounds a failing test — a passing one returns at once.
    const DELIVERY_TIMEOUT: Duration = Duration::from_secs(5);

    fn serving(dir: &Path) -> (ToggleServer, Receiver<DictationCommand>) {
        let (tx, rx) = unbounded();
        let server = ToggleInstance::claim(dir)
            .expect("claim")
            .serve(&tx)
            .expect("serve");
        (server, rx)
    }

    #[test]
    fn a_toggle_request_reaches_the_command_channel() {
        let dir = tempfile::tempdir().unwrap();
        let (_server, rx) = serving(dir.path());
        send_toggle(dir.path()).expect("toggle delivered");
        assert_eq!(
            rx.recv_timeout(DELIVERY_TIMEOUT),
            Ok(DictationCommand::Toggle)
        );
        assert!(rx.is_empty(), "exactly one command per request");
    }

    #[test]
    fn a_second_instance_is_refused_while_the_first_runs() {
        let dir = tempfile::tempdir().unwrap();
        let first = ToggleInstance::claim(dir.path()).expect("first claim");
        assert!(matches!(
            ToggleInstance::claim(dir.path()),
            Err(OsError::AlreadyRunning(_))
        ));
        drop(first);
        ToggleInstance::claim(dir.path()).expect("claim after the first instance exits");
    }

    #[test]
    fn a_stale_socket_left_by_a_crash_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        // Dropping a std listener leaves its socket file behind, as a crash does.
        drop(UnixListener::bind(dir.path().join(SOCKET_NAME)).unwrap());
        assert!(matches!(
            send_toggle(dir.path()),
            Err(OsError::NotRunning(_))
        ));
        let (_server, rx) = serving(dir.path());
        send_toggle(dir.path()).expect("toggle delivered");
        assert_eq!(
            rx.recv_timeout(DELIVERY_TIMEOUT),
            Ok(DictationCommand::Toggle)
        );
    }

    #[test]
    fn toggle_without_an_instance_is_not_running() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            send_toggle(dir.path()),
            Err(OsError::NotRunning(_))
        ));
    }

    #[test]
    fn a_stopped_server_removes_its_socket_and_releases_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let (server, _rx) = serving(dir.path());
        drop(server);
        assert!(!dir.path().join(SOCKET_NAME).exists());
        assert!(matches!(
            send_toggle(dir.path()),
            Err(OsError::NotRunning(_))
        ));
        ToggleInstance::claim(dir.path()).expect("lock released");
    }

    #[test]
    fn unknown_requests_are_rejected_and_forward_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (_server, rx) = serving(dir.path());
        for request in ["lizard", "", "TOGGLE", "toggle extra"] {
            let mut stream = UnixStream::connect(dir.path().join(SOCKET_NAME)).unwrap();
            writeln!(stream, "{request}").unwrap();
            let reply = read_line(&stream).unwrap().unwrap();
            assert!(
                reply.starts_with("unknown request"),
                "{request:?} → {reply:?}"
            );
        }
        send_toggle(dir.path()).expect("server still answers");
        assert_eq!(
            rx.recv_timeout(DELIVERY_TIMEOUT),
            Ok(DictationCommand::Toggle)
        );
        assert!(rx.is_empty(), "rejected requests forward nothing");
    }

    #[test]
    fn a_server_whose_command_channel_closed_reports_it_and_closes_its_socket() {
        let dir = tempfile::tempdir().unwrap();
        let (server, rx) = serving(dir.path());
        drop(rx);
        assert!(matches!(
            send_toggle(dir.path()),
            Err(OsError::ToggleRejected(reason)) if reason == "dictation is not running"
        ));
        assert!(matches!(
            server.failures().recv_timeout(DELIVERY_TIMEOUT),
            Ok(OsError::ToggleCommandsClosed)
        ));
        assert!(matches!(
            send_toggle(dir.path()),
            Err(OsError::NotRunning(_))
        ));
        assert_eq!(
            server.failures().recv_timeout(DELIVERY_TIMEOUT).err(),
            Some(RecvTimeoutError::Disconnected),
            "at most one failure, then the channel closes"
        );
        drop(server);
        ToggleInstance::claim(dir.path()).expect("lock released");
    }

    #[test]
    fn a_stopped_server_reports_no_failure() {
        let dir = tempfile::tempdir().unwrap();
        let (mut server, _rx) = serving(dir.path());
        server.stop();
        assert!(matches!(
            server.failures().try_recv(),
            Err(TryRecvError::Disconnected)
        ));
        server.stop();
    }

    #[test]
    fn a_client_that_hangs_up_without_a_request_forwards_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (_server, rx) = serving(dir.path());
        drop(UnixStream::connect(dir.path().join(SOCKET_NAME)).unwrap());
        send_toggle(dir.path()).expect("server still answers");
        assert_eq!(
            rx.recv_timeout(DELIVERY_TIMEOUT),
            Ok(DictationCommand::Toggle)
        );
        assert!(rx.is_empty(), "the silent client forwarded nothing");
    }

    #[test]
    fn only_a_broken_listener_ends_the_accept_loop() {
        let of = |errno| AcceptFailure::of(&std::io::Error::from_raw_os_error(errno));
        for errno in [libc::ECONNABORTED, libc::EINTR, libc::EPROTO] {
            assert_eq!(of(errno), AcceptFailure::Connection, "errno {errno}");
        }
        for errno in [libc::EMFILE, libc::ENFILE, libc::ENOBUFS, libc::ENOMEM] {
            assert_eq!(of(errno), AcceptFailure::Resources, "errno {errno}");
        }
        for errno in [libc::EBADF, libc::EINVAL, libc::ENOTSOCK, 0, -1] {
            assert_eq!(of(errno), AcceptFailure::Fatal, "errno {errno}");
        }
        let without_errno = std::io::Error::other("lizard");
        assert_eq!(AcceptFailure::of(&without_errno), AcceptFailure::Fatal);
    }

    #[test]
    fn the_runtime_dir_must_be_set_and_absolute() {
        for value in [None, Some(""), Some("relative/run")] {
            assert!(
                matches!(
                    runtime_dir(value.map(OsString::from)),
                    Err(OsError::RuntimeDirUnset)
                ),
                "{value:?}"
            );
        }
        assert_eq!(
            runtime_dir(Some("/run/user/1000".into())).unwrap(),
            PathBuf::from("/run/user/1000")
        );
    }
}
