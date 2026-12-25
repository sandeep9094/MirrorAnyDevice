//! Manage the pinned `scrcpy-server` `v5.0.1` lifecycle, reverse tunnel, logs,
//! and end-to-end mirroring session pipeline.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Sender, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::adb::{AdbClient, AdbError};
use crate::decoder::{self, DecoderInput, LatestFrame};
use crate::protocol::{self, ConfigMerger, ControlMessage, KeyAction, StreamEvent};

/// Version string passed as the first argument to `com.genymobile.scrcpy.Server`.
pub const SCRCPY_VERSION: &str = "5.0.1";
/// Expected local filename for the pinned `scrcpy-server` binary.
pub const SCRCPY_SERVER_FILENAME: &str = "scrcpy-server-v5.0.1";
/// Official published SHA-256 checksum for `scrcpy-server-v5.0.1`.
pub const SCRCPY_SERVER_SHA256: &str =
    "764eb6f79811d5211fe9df341120882ba9994c7a61b897d7bf3fb662e53bc536";
/// Destination path on the Android device used when pushing the server jar.
pub const DEVICE_SERVER_PATH: &str = "/data/local/tmp/scrcpy-server.jar";

const MAX_RECENT_LOGS: usize = 40;
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(15);
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(20);
const STOP_GRACE_PERIOD: Duration = Duration::from_secs(1);
const DECODER_QUEUE_CAPACITY: usize = 16;
const CONTROL_QUEUE_CAPACITY: usize = 64;

static SCID_COUNTER: AtomicU32 = AtomicU32::new(1);

/// Errors returned when verifying, starting, or accepting a `scrcpy-server` session.
#[derive(Debug, Error)]
pub enum ServerError {
    /// Local `scrcpy-server-v5.0.1` file does not exist.
    #[error("scrcpy-server file not found at '{path}'. Run scripts/fetch-server.sh first.")]
    ServerJarNotFound {
        /// Missing path that was checked.
        path: PathBuf,
    },

    /// Local `scrcpy-server` file failed SHA-256 verification.
    #[error(
        "SHA-256 mismatch for '{path}': expected {expected}, got {actual}. Re-download scrcpy-server {SCRCPY_VERSION}."
    )]
    ChecksumMismatch {
        /// Path of the file whose checksum failed.
        path: PathBuf,
        /// Expected official checksum.
        expected: &'static str,
        /// Computed lowercase hex checksum.
        actual: String,
    },

    /// Underlying `adb` command failure.
    #[error("ADB error: {0}")]
    Adb(#[from] AdbError),

    /// Network, file, or thread-spawn I/O error.
    #[error("Network/file I/O error: {0}")]
    Io(#[from] io::Error),

    /// Caller cancelled connection before the device connected.
    #[error("Connection cancelled before the device server connected")]
    Cancelled,

    /// Device-side server process terminated before connecting to the local socket.
    #[error("scrcpy-server exited before connecting (status {status:?}).\n{logs}")]
    ExitedEarly {
        /// Exit code of the `adb shell app_process` child process.
        status: Option<i32>,
        /// Recent lines captured from server stdout/stderr.
        logs: String,
    },

    /// Device-side server did not connect within the timeout window.
    #[error("Timed out waiting for scrcpy-server to connect after {timeout_secs}s.\n{logs}")]
    AcceptTimeout {
        /// Timeout duration in seconds.
        timeout_secs: u64,
        /// Recent lines captured from server stdout/stderr.
        logs: String,
    },
}

/// Locate the local `scrcpy-server-v5.0.1` binary.
/// Checks `SCRCPY_SERVER_PATH`, beside the current executable, then `./assets/`.
#[must_use]
pub fn default_server_path() -> PathBuf {
    if let Some(env_path) = std::env::var_os("SCRCPY_SERVER_PATH")
        && !env_path.is_empty()
    {
        return PathBuf::from(env_path);
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let adjacent_assets = dir.join("assets").join(SCRCPY_SERVER_FILENAME);
        if adjacent_assets.is_file() {
            return adjacent_assets;
        }
        let adjacent = dir.join(SCRCPY_SERVER_FILENAME);
        if adjacent.is_file() {
            return adjacent;
        }
    }

    PathBuf::from("assets").join(SCRCPY_SERVER_FILENAME)
}

/// Compute the lowercase hex SHA-256 digest of a file.
///
/// # Errors
/// - Returns [`ServerError::ServerJarNotFound`] if `path` does not exist or is not a file.
/// - Returns [`ServerError::Io`] if reading the file fails.
pub fn compute_sha256_hex(path: &Path) -> Result<String, ServerError> {
    if !path.is_file() {
        return Err(ServerError::ServerJarNotFound {
            path: path.to_path_buf(),
        });
    }

    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }

    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Verify that `path` matches [`SCRCPY_SERVER_SHA256`].
///
/// # Errors
/// - Propagates any error from [`compute_sha256_hex`].
/// - Returns [`ServerError::ChecksumMismatch`] if the digest does not match.
pub fn verify_server_sha256(path: &Path) -> Result<(), ServerError> {
    let actual = compute_sha256_hex(path)?;
    if actual != SCRCPY_SERVER_SHA256 {
        return Err(ServerError::ChecksumMismatch {
            path: path.to_path_buf(),
            expected: SCRCPY_SERVER_SHA256,
            actual,
        });
    }
    Ok(())
}

/// Generate a non-negative 31-bit SCID unique enough across repeated sessions.
#[must_use]
pub fn generate_scid() -> u32 {
    let time_mix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() ^ u64::from(d.subsec_nanos()));
    let pid = u64::from(std::process::id());
    let seq = u64::from(SCID_COUNTER.fetch_add(1, Ordering::Relaxed));
    let mixed = time_mix ^ pid.rotate_left(13) ^ seq.wrapping_mul(0x9e37_79b9);
    ((mixed ^ (mixed >> 32)) & 0x7fff_ffff) as u32
}

/// Format the abstract Unix socket name used by `scrcpy-server` for `scid`.
#[must_use]
pub fn format_socket_name(scid: u32) -> String {
    format!("scrcpy_{:08x}", scid & 0x7fff_ffff)
}

/// Build the `adb shell` arguments for `scrcpy-server v5.0.1` (video H.264 + control).
#[must_use]
pub fn build_server_args(scid: u32) -> Vec<String> {
    vec![
        format!("CLASSPATH={DEVICE_SERVER_PATH}"),
        "app_process".to_owned(),
        "/".to_owned(),
        "com.genymobile.scrcpy.Server".to_owned(),
        SCRCPY_VERSION.to_owned(),
        format!("scid={:08x}", scid & 0x7fff_ffff),
        "log_level=debug".to_owned(),
        "audio=false".to_owned(),
        "control=true".to_owned(),
        "video_codec=h264".to_owned(),
        "max_size=1280".to_owned(),
        "max_fps=30".to_owned(),
    ]
}

struct ReverseTunnel {
    adb: AdbClient,
    serial: String,
    socket_name: String,
    active: bool,
}

impl ReverseTunnel {
    fn open(
        adb: AdbClient,
        serial: String,
        socket_name: String,
        local_port: u16,
    ) -> Result<Self, AdbError> {
        adb.reverse(&serial, &socket_name, local_port)?;
        Ok(Self {
            adb,
            serial,
            socket_name,
            active: true,
        })
    }

    fn remove(&mut self) -> Result<(), AdbError> {
        if !self.active {
            return Ok(());
        }
        self.active = false;
        self.adb.reverse_remove(&self.serial, &self.socket_name)
    }
}

impl Drop for ReverseTunnel {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

fn spawn_log_reader<R: Read + Send + 'static>(
    reader: R,
    prefix: &'static str,
    recent: Arc<Mutex<VecDeque<String>>>,
    log_tx: Option<Sender<String>>,
) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name(format!("scrcpy-{prefix}"))
        .spawn(move || {
            let buffered = BufReader::new(reader);
            for line in buffered.lines() {
                let Ok(line) = line else {
                    break;
                };
                let formatted = format!("[server/{prefix}] {line}");
                if let Some(tx) = &log_tx {
                    let _ = tx.send(formatted.clone());
                }
                if let Ok(mut guard) = recent.lock() {
                    if guard.len() >= MAX_RECENT_LOGS {
                        guard.pop_front();
                    }
                    guard.push_back(formatted);
                }
            }
        })
}

fn format_recent_logs(recent: &Mutex<VecDeque<String>>) -> String {
    let guard = recent.lock().unwrap_or_else(PoisonError::into_inner);
    if guard.is_empty() {
        return "(no server output captured)".to_owned();
    }
    guard.iter().cloned().collect::<Vec<_>>().join("\n")
}

/// Connected TCP sockets accepted from `scrcpy-server` (video first, then control).
pub struct ServerStreams {
    /// Video stream socket carrying handshake + encoded H.264 frames.
    pub video: TcpStream,
    /// Control stream socket receiving client input/navigation commands.
    pub control: TcpStream,
}

/// Manages a running `scrcpy-server v5.0.1` process, its log capture threads,
/// and cleanup of the `adb reverse` tunnel and process on stop/drop.
pub struct ServerSession {
    child: Option<Child>,
    tunnel: ReverseTunnel,
    shutdown_handles: Vec<TcpStream>,
    log_threads: Vec<JoinHandle<()>>,
    recent_logs: Arc<Mutex<VecDeque<String>>>,
    stopped: bool,
}

impl ServerSession {
    /// Verify and push the server jar, open a local TCP listener, set up `adb reverse`,
    /// launch `app_process`, and accept the device's video and control socket connections.
    ///
    /// Returns the running session handle paired with the connected [`ServerStreams`].
    ///
    /// # Errors
    /// - Returns [`ServerError::ServerJarNotFound`] or [`ServerError::ChecksumMismatch`] if the jar check fails.
    /// - Returns [`ServerError::Adb`] or [`ServerError::Io`] on setup or thread-spawn failure.
    /// - Returns [`ServerError::Cancelled`], [`ServerError::ExitedEarly`], or
    ///   [`ServerError::AcceptTimeout`] if accepting either connection fails.
    pub fn start(
        adb: &AdbClient,
        serial: &str,
        server_path: &Path,
        cancel: &AtomicBool,
        log_tx: Option<Sender<String>>,
    ) -> Result<(Self, ServerStreams), ServerError> {
        verify_server_sha256(server_path)?;
        adb.push(serial, server_path, DEVICE_SERVER_PATH)?;

        let scid = generate_scid();
        let socket_name = format_socket_name(scid);

        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let local_port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;

        let mut tunnel =
            ReverseTunnel::open(adb.clone(), serial.to_owned(), socket_name, local_port)?;

        let args = build_server_args(scid);
        let mut child = adb.spawn_shell(serial, &args)?;

        let recent_logs = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_RECENT_LOGS)));
        let mut log_threads = Vec::new();
        let spawn_result = (|| -> io::Result<()> {
            if let Some(stdout) = child.stdout.take() {
                log_threads.push(spawn_log_reader(
                    stdout,
                    "stdout",
                    Arc::clone(&recent_logs),
                    log_tx.clone(),
                )?);
            }
            if let Some(stderr) = child.stderr.take() {
                log_threads.push(spawn_log_reader(
                    stderr,
                    "stderr",
                    Arc::clone(&recent_logs),
                    log_tx,
                )?);
            }
            Ok(())
        })();

        if let Err(err) = spawn_result {
            stop_child(&mut child);
            for handle in log_threads {
                let _ = handle.join();
            }
            let _ = tunnel.remove();
            return Err(err.into());
        }

        // DesktopConnection.open connects video first, then control (when audio=false).
        let mut accept_pair = || -> Result<(TcpStream, TcpStream), ServerError> {
            let video = accept_with_watch(&listener, &mut child, cancel, &recent_logs)?;
            let control = accept_with_watch(&listener, &mut child, cancel, &recent_logs)?;
            Ok((video, control))
        };
        let (video, control) = match accept_pair() {
            Ok(pair) => pair,
            Err(err) => {
                stop_child(&mut child);
                for handle in log_threads {
                    let _ = handle.join();
                }
                let _ = tunnel.remove();
                return Err(err);
            }
        };

        // Just like official scrcpy `server.c`, once the server has connected,
        // the `adb reverse` mapping is no longer needed.
        let _ = tunnel.remove();

        for s in [&video, &control] {
            s.set_nonblocking(false)?;
            s.set_nodelay(true)?;
        }
        let shutdown_handles = vec![video.try_clone()?, control.try_clone()?];

        Ok((
            Self {
                child: Some(child),
                tunnel,
                shutdown_handles,
                log_threads,
                recent_logs,
                stopped: false,
            },
            ServerStreams { video, control },
        ))
    }

    /// Return recent stdout/stderr lines captured from the device server.
    #[must_use]
    pub fn recent_logs(&self) -> String {
        format_recent_logs(&self.recent_logs)
    }

    /// Close sockets, stop and reap `app_process`, join log threads,
    /// and ensure any remaining `adb reverse` entry is removed. Safe to call repeatedly.
    pub fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;

        for handle in self.shutdown_handles.drain(..) {
            let _ = handle.shutdown(Shutdown::Both);
        }

        if let Some(mut child) = self.child.take() {
            stop_child(&mut child);
        }

        for handle in self.log_threads.drain(..) {
            let _ = handle.join();
        }

        let _ = self.tunnel.remove();
    }
}

impl Drop for ServerSession {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Lifecycle events emitted by [`MirrorSession`] to its caller (e.g. UI).
#[derive(Debug, Clone)]
pub enum SessionEvent {
    /// Session startup (push, tunnel, server launch) has begun.
    Starting,
    /// Handshake succeeded and video packets are about to be decoded.
    Connected {
        /// Device name reported by the server handshake.
        device_name: String,
        /// Initial video width in pixels.
        width: u32,
        /// Initial video height in pixels.
        height: u32,
    },
    /// Video session dimensions changed (e.g. rotation or resize).
    Resized {
        /// Updated video width in pixels.
        width: u32,
        /// Updated video height in pixels.
        height: u32,
    },
    /// Active H.264 decoder backend (e.g. `"videotoolbox"`, `"d3d11va"`, `"vaapi"`, `"software"`).
    DecoderBackend(&'static str),
    /// A stdout/stderr log line from `scrcpy-server`.
    Log(String),
    /// Session ended cleanly (`error: None`) or due to a failure.
    Ended {
        /// Readable failure message, or `None` when stopped intentionally.
        error: Option<String>,
    },
}

struct SessionTarget {
    adb: AdbClient,
    serial: String,
    server_path: PathBuf,
}

struct SessionControl {
    cancel: Arc<AtomicBool>,
    shutdown_sockets: Arc<Mutex<Vec<TcpStream>>>,
    control_tx: Arc<Mutex<Option<SyncSender<ControlMessage>>>>,
}

/// High-level mirroring session owning the server process, stream demuxer,
/// H.264 decoder thread, control writer thread, and clean shutdown on stop or drop.
pub struct MirrorSession {
    control: SessionControl,
    worker: Option<JoinHandle<()>>,
}

impl MirrorSession {
    /// Spawn a background session that starts `scrcpy-server`, demuxes the video stream,
    /// forwards control messages, decodes H.264 frames into `latest_frame`, and reports lifecycle events.
    ///
    /// # Errors
    /// Returns [`ServerError::Io`] if spawning the session worker thread fails.
    pub fn start<FFrame, FEvent>(
        adb: AdbClient,
        serial: String,
        server_path: PathBuf,
        latest_frame: Arc<LatestFrame>,
        on_frame: FFrame,
        on_event: FEvent,
    ) -> Result<Self, ServerError>
    where
        FFrame: Fn() + Send + 'static,
        FEvent: Fn(SessionEvent) + Send + Sync + 'static,
    {
        let target = SessionTarget {
            adb,
            serial,
            server_path,
        };
        let (control_tx, control_rx) = mpsc::sync_channel::<ControlMessage>(CONTROL_QUEUE_CAPACITY);
        let control = SessionControl {
            cancel: Arc::new(AtomicBool::new(false)),
            shutdown_sockets: Arc::new(Mutex::new(Vec::new())),
            control_tx: Arc::new(Mutex::new(Some(control_tx))),
        };
        let worker_control = SessionControl {
            cancel: Arc::clone(&control.cancel),
            shutdown_sockets: Arc::clone(&control.shutdown_sockets),
            control_tx: Arc::clone(&control.control_tx),
        };
        let on_event = Arc::new(on_event);

        let worker = thread::Builder::new()
            .name("mirror-session".to_owned())
            .spawn(move || {
                run_mirror_session(
                    &target,
                    &worker_control,
                    control_rx,
                    latest_frame,
                    on_frame,
                    &on_event,
                );
            })?;

        Ok(Self {
            control,
            worker: Some(worker),
        })
    }

    /// Queue a control message for the device without blocking the UI thread.
    /// Returns `false` if the session has ended or the control queue is full.
    #[must_use]
    pub fn send_control(&self, msg: ControlMessage) -> bool {
        let guard = self
            .control
            .control_tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.as_ref().is_some_and(|tx| tx.try_send(msg).is_ok())
    }

    /// Queue an Android key press (`Down` followed by `Up`) for `keycode`.
    #[must_use]
    pub fn press_key(&self, keycode: u32) -> bool {
        let down = self.send_control(ControlMessage::InjectKeycode {
            action: KeyAction::Down,
            keycode,
            repeat: 0,
            meta_state: 0,
        });
        let up = self.send_control(ControlMessage::InjectKeycode {
            action: KeyAction::Up,
            keycode,
            repeat: 0,
            meta_state: 0,
        });
        down && up
    }

    /// Signal the session to stop without blocking the caller (useful from the UI thread).
    /// Follow up with [`Self::stop`] once [`SessionEvent::Ended`] arrives or during app shutdown.
    pub fn request_stop(&self) {
        self.control.cancel.store(true, Ordering::Relaxed);
        {
            let mut tx_guard = self
                .control
                .control_tx
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *tx_guard = None;
        }
        let guard = self
            .control
            .shutdown_sockets
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for stream in guard.iter() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    /// Stop the session and wait for the server process, tunnel cleanup, demuxer,
    /// control writer, and decoder threads to finish completely. Safe to call repeatedly.
    pub fn stop(&mut self) {
        self.request_stop();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        let mut guard = self
            .control
            .shutdown_sockets
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.clear();
    }
}

impl Drop for MirrorSession {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_mirror_session<FFrame, FEvent>(
    target: &SessionTarget,
    control: &SessionControl,
    control_rx: mpsc::Receiver<ControlMessage>,
    latest_frame: Arc<LatestFrame>,
    on_frame: FFrame,
    on_event: &Arc<FEvent>,
) where
    FFrame: Fn() + Send + 'static,
    FEvent: Fn(SessionEvent) + Send + Sync + 'static,
{
    on_event(SessionEvent::Starting);

    let (log_tx, log_rx) = mpsc::channel::<String>();
    let log_forward_cb = Arc::clone(on_event);
    let log_forwarder = match thread::Builder::new()
        .name("mirror-log-forward".to_owned())
        .spawn(move || {
            for line in log_rx {
                log_forward_cb(SessionEvent::Log(line));
            }
        }) {
        Ok(handle) => handle,
        Err(err) => {
            on_event(SessionEvent::Ended {
                error: Some(format!("Failed to spawn log forwarder thread: {err}")),
            });
            return;
        }
    };

    let (mut server, mut streams) = match ServerSession::start(
        &target.adb,
        &target.serial,
        &target.server_path,
        &control.cancel,
        Some(log_tx),
    ) {
        Ok(pair) => pair,
        Err(err) => {
            let _ = log_forwarder.join();
            let error = if matches!(err, ServerError::Cancelled)
                || control.cancel.load(Ordering::Relaxed)
            {
                None
            } else {
                Some(err.to_string())
            };
            on_event(SessionEvent::Ended { error });
            return;
        }
    };

    {
        let mut guard = control
            .shutdown_sockets
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Ok(cloned) = streams.video.try_clone() {
            guard.push(cloned);
        }
        if let Ok(cloned) = streams.control.try_clone() {
            guard.push(cloned);
        }
    }

    let control_writer = spawn_control_writer(streams.control, control_rx);

    let mut terminal_error = if control.cancel.load(Ordering::Relaxed) {
        None
    } else {
        run_stream_and_decoder(
            &mut streams.video,
            &mut server,
            &control.cancel,
            latest_frame,
            on_frame,
            on_event,
        )
    };

    // Drop control_tx before joining control_writer so the writer exits even if the UI hasn't stopped yet.
    {
        let mut tx_guard = control
            .control_tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *tx_guard = None;
    }
    if let Ok(handle) = control_writer {
        let _ = handle.join();
    }

    {
        let mut guard = control
            .shutdown_sockets
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.clear();
    }

    server.stop();
    let _ = log_forwarder.join();

    if control.cancel.load(Ordering::Relaxed) {
        terminal_error = None;
    }
    on_event(SessionEvent::Ended {
        error: terminal_error,
    });
}

fn spawn_control_writer(
    mut stream: TcpStream,
    control_rx: mpsc::Receiver<ControlMessage>,
) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("mirror-control-writer".to_owned())
        .spawn(move || {
            let mut buf = Vec::with_capacity(64);
            for msg in control_rx {
                msg.encode(&mut buf);
                if stream.write_all(&buf).is_err() {
                    break;
                }
            }
        })
}

fn run_stream_and_decoder<FFrame, FEvent>(
    stream: &mut TcpStream,
    server: &mut ServerSession,
    cancel: &AtomicBool,
    latest_frame: Arc<LatestFrame>,
    on_frame: FFrame,
    on_event: &Arc<FEvent>,
) -> Option<String>
where
    FFrame: Fn() + Send + 'static,
    FEvent: Fn(SessionEvent) + Send + Sync + 'static,
{
    let info = match protocol::read_handshake(stream) {
        Ok(info) => info,
        Err(err) => {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            return Some(format!(
                "Failed to read scrcpy stream handshake: {err}\n{}",
                server.recent_logs()
            ));
        }
    };

    on_event(SessionEvent::Connected {
        device_name: info.device_name,
        width: info.initial_session.width,
        height: info.initial_session.height,
    });

    let (pkt_tx, pkt_rx) = mpsc::sync_channel::<DecoderInput>(DECODER_QUEUE_CAPACITY);
    let backend_cb = Arc::clone(on_event);
    let decoder_handle =
        match decoder::spawn_decoder_thread(pkt_rx, latest_frame, on_frame, move |backend| {
            backend_cb(SessionEvent::DecoderBackend(backend));
        }) {
            Ok(handle) => handle,
            Err(err) => return Some(format!("Failed to start video decoder: {err}")),
        };

    let mut merger = ConfigMerger::new();
    let mut read_error: Option<String> = None;

    loop {
        if cancel.load(Ordering::Relaxed) {
            break;
        }

        match protocol::read_next_event(stream) {
            Ok(None) => {
                if !cancel.load(Ordering::Relaxed) {
                    read_error = Some(format!(
                        "Device disconnected or stopped streaming.\n{}",
                        server.recent_logs()
                    ));
                }
                break;
            }
            Ok(Some(StreamEvent::SessionChanged(session))) => {
                merger.clear();
                on_event(SessionEvent::Resized {
                    width: session.width,
                    height: session.height,
                });
                if pkt_tx
                    .send(DecoderInput::SessionChanged {
                        width: session.width,
                        height: session.height,
                    })
                    .is_err()
                {
                    break;
                }
            }
            Ok(Some(StreamEvent::Packet(packet))) => {
                if let Some(merged) = merger.merge(packet)
                    && pkt_tx.send(DecoderInput::Packet(merged)).is_err()
                {
                    break;
                }
            }
            Err(err) => {
                if !cancel.load(Ordering::Relaxed) {
                    read_error = Some(format!(
                        "Video stream error: {err}\n{}",
                        server.recent_logs()
                    ));
                }
                break;
            }
        }
    }

    drop(pkt_tx);

    let decoder_error = match decoder_handle.join() {
        Ok(Ok(())) => None,
        Ok(Err(err)) => Some(format!("Video decoder error: {err}")),
        Err(_) => Some("Video decoder thread panicked.".to_owned()),
    };

    read_error.or(decoder_error)
}

fn accept_with_watch(
    listener: &TcpListener,
    child: &mut Child,
    cancel: &AtomicBool,
    recent_logs: &Mutex<VecDeque<String>>,
) -> Result<TcpStream, ServerError> {
    let deadline = Instant::now() + ACCEPT_TIMEOUT;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ServerError::Cancelled);
        }

        match listener.accept() {
            Ok((stream, _addr)) => return Ok(stream),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(ServerError::Io(e)),
        }

        if let Some(status) = child.try_wait()? {
            // Brief yield so log reader threads can flush final lines.
            thread::sleep(Duration::from_millis(50));
            return Err(ServerError::ExitedEarly {
                status: status.code(),
                logs: format_recent_logs(recent_logs),
            });
        }

        if Instant::now() >= deadline {
            return Err(ServerError::AcceptTimeout {
                timeout_secs: ACCEPT_TIMEOUT.as_secs(),
                logs: format_recent_logs(recent_logs),
            });
        }

        thread::sleep(ACCEPT_POLL_INTERVAL);
    }
}

fn stop_child(child: &mut Child) {
    let deadline = Instant::now() + STOP_GRACE_PERIOD;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(25));
            }
            _ => break,
        }
    }

    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    mod build_server_args {
        use super::*;

        #[test]
        fn matches_v5_0_1_video_only_options() {
            let args = build_server_args(0x0123_abcd);
            assert_eq!(
                args,
                vec![
                    "CLASSPATH=/data/local/tmp/scrcpy-server.jar",
                    "app_process",
                    "/",
                    "com.genymobile.scrcpy.Server",
                    "5.0.1",
                    "scid=0123abcd",
                    "log_level=debug",
                    "audio=false",
                    "control=true",
                    "video_codec=h264",
                    "max_size=1280",
                    "max_fps=30",
                ]
            );
        }
    }

    mod scid {
        use super::*;

        #[test]
        fn generated_scid_has_cleared_sign_bit() {
            assert_eq!(generate_scid() & 0x8000_0000, 0);
        }

        #[test]
        fn format_socket_name_masks_high_bit_and_zero_pads() {
            assert_eq!(format_socket_name(0x8fff_000a), "scrcpy_0fff000a");
        }
    }

    mod verify_server_sha256 {
        use super::*;

        #[test]
        fn rejects_corrupt_file() {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let bad = std::env::temp_dir().join(format!("bad_scrcpy_{nanos}.jar"));
            fs::write(&bad, b"not a real jar").unwrap();
            let err = verify_server_sha256(&bad).unwrap_err();
            let _ = fs::remove_file(&bad);
            assert!(
                matches!(err, ServerError::ChecksumMismatch { .. }),
                "expected ChecksumMismatch, got {err:?}"
            );
        }

        #[test]
        fn accepts_downloaded_v5_0_1_server_jar() {
            let repo_jar = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("assets")
                .join(SCRCPY_SERVER_FILENAME);
            if repo_jar.is_file() {
                assert!(
                    verify_server_sha256(&repo_jar).is_ok(),
                    "downloaded jar failed checksum verification"
                );
            }
        }
    }
}
