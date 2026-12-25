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
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::adb::{AdbClient, AdbError};
use crate::audio;
use crate::decoder::{self, DecoderInput, LatestFrame};
use crate::protocol::{self, ConfigMerger, ControlMessage, KeyAction, ProtocolError, StreamEvent};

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
const MAX_RECONNECT_ATTEMPTS: u32 = 5;
const MAX_BACKOFF_SECS: u64 = 15;
const HEALTHY_SESSION_RESET_SECS: u64 = 5;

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

impl ServerError {
    /// Return `true` when this error may recover on automatic reconnect.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::ServerJarNotFound { .. } | Self::ChecksumMismatch { .. } | Self::Cancelled => {
                false
            }
            Self::Adb(err) => err.is_retryable(),
            Self::Io(_) | Self::ExitedEarly { .. } | Self::AcceptTimeout { .. } => true,
        }
    }
}

/// Locate the local `scrcpy-server-v5.0.1` binary.
/// Checks `SCRCPY_SERVER_PATH`, beside the current executable, `.app/Contents/Resources`,
/// then `./assets/`.
#[must_use]
pub fn default_server_path() -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    resolve_server_path_from(
        std::env::var_os("SCRCPY_SERVER_PATH").as_deref(),
        exe_dir.as_deref(),
    )
}

fn resolve_server_path_from(env_path: Option<&std::ffi::OsStr>, exe_dir: Option<&Path>) -> PathBuf {
    if let Some(raw) = env_path
        && !raw.is_empty()
    {
        return PathBuf::from(raw);
    }

    if let Some(dir) = exe_dir {
        let adjacent_assets = dir.join("assets").join(SCRCPY_SERVER_FILENAME);
        if adjacent_assets.is_file() {
            return adjacent_assets;
        }
        let adjacent = dir.join(SCRCPY_SERVER_FILENAME);
        if adjacent.is_file() {
            return adjacent;
        }
        if let Some(contents_dir) = dir.parent() {
            let bundle_res = contents_dir.join("Resources").join(SCRCPY_SERVER_FILENAME);
            if bundle_res.is_file() {
                return bundle_res;
            }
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

/// Build the `adb shell` arguments for `scrcpy-server v5.0.1` (video H.264, control, optional Opus audio).
#[must_use]
pub fn build_server_args(scid: u32, audio_enabled: bool) -> Vec<String> {
    let mut args = vec![
        format!("CLASSPATH={DEVICE_SERVER_PATH}"),
        "app_process".to_owned(),
        "/".to_owned(),
        "com.genymobile.scrcpy.Server".to_owned(),
        SCRCPY_VERSION.to_owned(),
        format!("scid={:08x}", scid & 0x7fff_ffff),
        "log_level=debug".to_owned(),
        format!("audio={audio_enabled}"),
        "control=true".to_owned(),
        "video_codec=h264".to_owned(),
        "max_size=1280".to_owned(),
        "max_fps=30".to_owned(),
    ];
    if audio_enabled {
        args.push("audio_codec=opus".to_owned());
    }
    args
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

/// Connected TCP sockets accepted from `scrcpy-server` (video, optional audio, then control).
pub struct ServerStreams {
    /// Video stream socket carrying handshake + encoded H.264 frames.
    pub video: TcpStream,
    /// Optional audio stream socket carrying codec ID + Opus frames.
    pub audio: Option<TcpStream>,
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
    /// launch `app_process`, and accept the device's video, optional audio, and control connections.
    ///
    /// Returns the running session handle paired with the connected [`ServerStreams`].
    ///
    /// # Errors
    /// - Returns [`ServerError::ServerJarNotFound`] or [`ServerError::ChecksumMismatch`] if the jar check fails.
    /// - Returns [`ServerError::Adb`] or [`ServerError::Io`] on setup or thread-spawn failure.
    /// - Returns [`ServerError::Cancelled`], [`ServerError::ExitedEarly`], or
    ///   [`ServerError::AcceptTimeout`] if accepting any connection fails.
    pub fn start(
        adb: &AdbClient,
        serial: &str,
        server_path: &Path,
        audio_enabled: bool,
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

        let args = build_server_args(scid, audio_enabled);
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

        // DesktopConnection.open connects video, then audio (when enabled), then control.
        let mut accept_all =
            || -> Result<(TcpStream, Option<TcpStream>, TcpStream), ServerError> {
                let video = accept_with_watch(&listener, &mut child, cancel, &recent_logs)?;
                let audio = if audio_enabled {
                    Some(accept_with_watch(
                        &listener,
                        &mut child,
                        cancel,
                        &recent_logs,
                    )?)
                } else {
                    None
                };
                let control = accept_with_watch(&listener, &mut child, cancel, &recent_logs)?;
                Ok((video, audio, control))
            };
        let (video, audio, control) = match accept_all() {
            Ok(tuple) => tuple,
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

        for s in [&video, &control].into_iter().chain(audio.as_ref()) {
            s.set_nonblocking(false)?;
            s.set_nodelay(true)?;
        }
        let mut shutdown_handles = vec![video.try_clone()?, control.try_clone()?];
        if let Some(ref audio_stream) = audio {
            shutdown_handles.push(audio_stream.try_clone()?);
        }

        Ok((
            Self {
                child: Some(child),
                tunnel,
                shutdown_handles,
                log_threads,
                recent_logs,
                stopped: false,
            },
            ServerStreams {
                video,
                audio,
                control,
            },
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
    /// Device or host audio forwarding was unavailable (video mirroring continues normally).
    AudioUnavailable(String),
    /// Transient disconnect or startup failure; session is waiting before reconnecting.
    Reconnecting {
        /// 1-based reconnect attempt number about to be tried.
        attempt: u32,
        /// Maximum reconnect attempts before giving up.
        max_attempts: u32,
        /// Delay before the next reconnect attempt, in seconds.
        delay_secs: u64,
        /// Human-readable reason the previous attempt stopped.
        reason: String,
    },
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
    audio_enabled: bool,
}

struct SessionControl {
    cancel: Arc<AtomicBool>,
    cancel_cv: Arc<(Mutex<bool>, Condvar)>,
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
        audio_enabled: bool,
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
            audio_enabled,
        };
        let control = SessionControl {
            cancel: Arc::new(AtomicBool::new(false)),
            cancel_cv: Arc::new((Mutex::new(false), Condvar::new())),
            shutdown_sockets: Arc::new(Mutex::new(Vec::new())),
            control_tx: Arc::new(Mutex::new(None)),
        };
        let worker_control = SessionControl {
            cancel: Arc::clone(&control.cancel),
            cancel_cv: Arc::clone(&control.cancel_cv),
            shutdown_sockets: Arc::clone(&control.shutdown_sockets),
            control_tx: Arc::clone(&control.control_tx),
        };
        let on_event = Arc::new(on_event);
        let on_frame = Arc::new(Mutex::new(on_frame));

        let worker = thread::Builder::new()
            .name("mirror-session".to_owned())
            .spawn(move || {
                run_mirror_session(
                    &target,
                    &worker_control,
                    &latest_frame,
                    &on_frame,
                    &on_event,
                );
            })?;

        Ok(Self {
            control,
            worker: Some(worker),
        })
    }

    /// Queue a control message for the device without blocking the UI thread.
    /// Returns `false` if the session has ended, is reconnecting, or the control queue is full.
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
            let (lock, cv) = &*self.control.cancel_cv;
            let mut cancelled = lock.lock().unwrap_or_else(PoisonError::into_inner);
            *cancelled = true;
            cv.notify_all();
        }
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

#[derive(Debug)]
struct StreamFailure {
    message: String,
    retryable: bool,
}

enum AttemptResult {
    Cancelled,
    Failed {
        connected_at: Option<Instant>,
        failure: StreamFailure,
    },
}

fn backoff_delay(attempt: u32) -> Option<Duration> {
    if attempt == 0 || attempt > MAX_RECONNECT_ATTEMPTS {
        return None;
    }
    let shift = attempt.saturating_sub(1).min(4);
    let secs = (1_u64 << shift).min(MAX_BACKOFF_SECS);
    Some(Duration::from_secs(secs))
}

fn should_reset_attempts(connected_at: Option<Instant>) -> bool {
    connected_at.is_some_and(|at| at.elapsed() >= Duration::from_secs(HEALTHY_SESSION_RESET_SECS))
}

fn wait_or_cancel(cancel_cv: &(Mutex<bool>, Condvar), delay: Duration) -> bool {
    let (lock, cv) = cancel_cv;
    let guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let (guard, _) = cv
        .wait_timeout_while(guard, delay, |cancelled| !*cancelled)
        .unwrap_or_else(PoisonError::into_inner);
    *guard
}

fn run_mirror_session<FFrame, FEvent>(
    target: &SessionTarget,
    control: &SessionControl,
    latest_frame: &Arc<LatestFrame>,
    on_frame: &Arc<Mutex<FFrame>>,
    on_event: &Arc<FEvent>,
) where
    FFrame: Fn() + Send + 'static,
    FEvent: Fn(SessionEvent) + Send + Sync + 'static,
{
    let mut attempt = 0_u32;

    loop {
        if control.cancel.load(Ordering::Relaxed) {
            on_event(SessionEvent::Ended { error: None });
            return;
        }

        on_event(SessionEvent::Starting);

        let frame_cb_ref = Arc::clone(on_frame);
        match run_single_attempt(
            target,
            control,
            Arc::clone(latest_frame),
            move || {
                let guard = frame_cb_ref.lock().unwrap_or_else(PoisonError::into_inner);
                guard();
            },
            on_event,
        ) {
            AttemptResult::Cancelled => {
                on_event(SessionEvent::Ended { error: None });
                return;
            }
            AttemptResult::Failed {
                connected_at,
                failure,
            } => {
                if !failure.retryable {
                    on_event(SessionEvent::Ended {
                        error: Some(failure.message),
                    });
                    return;
                }

                if should_reset_attempts(connected_at) {
                    attempt = 0;
                }
                attempt = attempt.saturating_add(1);

                let Some(delay) = backoff_delay(attempt) else {
                    on_event(SessionEvent::Ended {
                        error: Some(failure.message),
                    });
                    return;
                };

                on_event(SessionEvent::Reconnecting {
                    attempt,
                    max_attempts: MAX_RECONNECT_ATTEMPTS,
                    delay_secs: delay.as_secs(),
                    reason: failure.message,
                });

                if wait_or_cancel(&control.cancel_cv, delay) {
                    on_event(SessionEvent::Ended { error: None });
                    return;
                }
            }
        }
    }
}

fn spawn_log_forwarder<FEvent>(
    on_event: &Arc<FEvent>,
) -> io::Result<(Sender<String>, JoinHandle<()>)>
where
    FEvent: Fn(SessionEvent) + Send + Sync + 'static,
{
    let (log_tx, log_rx) = mpsc::channel::<String>();
    let log_forward_cb = Arc::clone(on_event);
    let handle = thread::Builder::new()
        .name("mirror-log-forward".to_owned())
        .spawn(move || {
            for line in log_rx {
                log_forward_cb(SessionEvent::Log(line));
            }
        })?;
    Ok((log_tx, handle))
}

fn run_single_attempt<FFrame, FEvent>(
    target: &SessionTarget,
    control: &SessionControl,
    latest_frame: Arc<LatestFrame>,
    on_frame: FFrame,
    on_event: &Arc<FEvent>,
) -> AttemptResult
where
    FFrame: Fn() + Send + 'static,
    FEvent: Fn(SessionEvent) + Send + Sync + 'static,
{
    let (log_tx, log_forwarder) = match spawn_log_forwarder(on_event) {
        Ok(pair) => pair,
        Err(err) => {
            return AttemptResult::Failed {
                connected_at: None,
                failure: StreamFailure {
                    message: format!("Failed to spawn log forwarder thread: {err}"),
                    retryable: false,
                },
            };
        }
    };

    let (mut server, mut streams) = match ServerSession::start(
        &target.adb,
        &target.serial,
        &target.server_path,
        target.audio_enabled,
        &control.cancel,
        Some(log_tx),
    ) {
        Ok(pair) => pair,
        Err(err) => {
            let _ = log_forwarder.join();
            if matches!(err, ServerError::Cancelled) || control.cancel.load(Ordering::Relaxed) {
                return AttemptResult::Cancelled;
            }
            return AttemptResult::Failed {
                connected_at: None,
                failure: StreamFailure {
                    retryable: err.is_retryable(),
                    message: err.to_string(),
                },
            };
        }
    };

    let (control_tx, control_rx) = mpsc::sync_channel::<ControlMessage>(CONTROL_QUEUE_CAPACITY);
    register_attempt_handles(
        control,
        &streams.video,
        streams.audio.as_ref(),
        &streams.control,
        control_tx,
    );
    let control_writer = spawn_control_writer(streams.control, control_rx);

    let audio_thread = streams.audio.and_then(|audio_stream| {
        let audio_cb = Arc::clone(on_event);
        match audio::spawn_audio_thread(audio_stream, Arc::clone(&control.cancel), move |msg| {
            audio_cb(SessionEvent::AudioUnavailable(msg));
        }) {
            Ok(handle) => Some(handle),
            Err(err) => {
                on_event(SessionEvent::AudioUnavailable(format!(
                    "Failed to start audio playback: {err}"
                )));
                None
            }
        }
    });

    let (connected_at, stream_result) = if control.cancel.load(Ordering::Relaxed) {
        (None, Ok(()))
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

    cleanup_attempt_handles(control, control_writer, audio_thread);
    server.stop();
    let _ = log_forwarder.join();

    if control.cancel.load(Ordering::Relaxed) {
        return AttemptResult::Cancelled;
    }

    match stream_result {
        Ok(()) => AttemptResult::Cancelled,
        Err(failure) => AttemptResult::Failed {
            connected_at,
            failure,
        },
    }
}

fn register_attempt_handles(
    control: &SessionControl,
    video: &TcpStream,
    audio: Option<&TcpStream>,
    control_stream: &TcpStream,
    control_tx: SyncSender<ControlMessage>,
) {
    {
        let mut guard = control
            .shutdown_sockets
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for stream in [video, control_stream].into_iter().chain(audio) {
            if let Ok(cloned) = stream.try_clone() {
                guard.push(cloned);
            }
        }
    }
    if !control.cancel.load(Ordering::Relaxed) {
        let mut tx_guard = control
            .control_tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *tx_guard = Some(control_tx);
    }
}

fn cleanup_attempt_handles(
    control: &SessionControl,
    control_writer: io::Result<JoinHandle<()>>,
    audio_thread: Option<JoinHandle<()>>,
) {
    // Drop control_tx before joining control_writer so the writer exits even if the UI hasn't stopped yet.
    {
        let mut tx_guard = control
            .control_tx
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *tx_guard = None;
    }
    {
        let mut guard = control
            .shutdown_sockets
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for stream in guard.drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
    if let Ok(handle) = control_writer {
        let _ = handle.join();
    }
    if let Some(handle) = audio_thread {
        let _ = handle.join();
    }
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
) -> (Option<Instant>, Result<(), StreamFailure>)
where
    FFrame: Fn() + Send + 'static,
    FEvent: Fn(SessionEvent) + Send + Sync + 'static,
{
    let info = match protocol::read_handshake(stream) {
        Ok(info) => info,
        Err(err) => {
            if cancel.load(Ordering::Relaxed) {
                return (None, Ok(()));
            }
            let retryable = !matches!(
                err,
                ProtocolError::StreamDisabled
                    | ProtocolError::DeviceConfigError
                    | ProtocolError::UnsupportedCodec(_)
            );
            return (
                None,
                Err(StreamFailure {
                    message: format!(
                        "Failed to read scrcpy stream handshake: {err}\n{}",
                        server.recent_logs()
                    ),
                    retryable,
                }),
            );
        }
    };

    let connected_at = Some(Instant::now());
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
            Err(err) => {
                return (
                    connected_at,
                    Err(StreamFailure {
                        message: format!("Failed to start video decoder: {err}"),
                        retryable: false,
                    }),
                );
            }
        };

    let read_error = pump_video_events(stream, server, cancel, &pkt_tx, on_event);
    drop(pkt_tx);

    let decoder_error = match decoder_handle.join() {
        Ok(Ok(())) => None,
        Ok(Err(err)) => Some(StreamFailure {
            message: format!("Video decoder error: {err}"),
            retryable: true,
        }),
        Err(_) => Some(StreamFailure {
            message: "Video decoder thread panicked.".to_owned(),
            retryable: true,
        }),
    };

    match read_error.or(decoder_error) {
        Some(err) => (connected_at, Err(err)),
        None => (connected_at, Ok(())),
    }
}

fn pump_video_events<FEvent>(
    stream: &mut TcpStream,
    server: &ServerSession,
    cancel: &AtomicBool,
    pkt_tx: &SyncSender<DecoderInput>,
    on_event: &Arc<FEvent>,
) -> Option<StreamFailure>
where
    FEvent: Fn(SessionEvent) + Send + Sync + 'static,
{
    let mut merger = ConfigMerger::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }

        match protocol::read_next_event(stream) {
            Ok(None) => {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                return Some(StreamFailure {
                    message: format!(
                        "Device disconnected or stopped streaming.\n{}",
                        server.recent_logs()
                    ),
                    retryable: true,
                });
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
                    return None;
                }
            }
            Ok(Some(StreamEvent::Packet(packet))) => {
                if let Some(merged) = merger.merge(packet)
                    && pkt_tx.send(DecoderInput::Packet(merged)).is_err()
                {
                    return None;
                }
            }
            Err(err) => {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                return Some(StreamFailure {
                    message: format!("Video stream error: {err}\n{}", server.recent_logs()),
                    retryable: true,
                });
            }
        }
    }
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
        fn matches_v5_0_1_video_and_control_when_audio_disabled() {
            let args = build_server_args(0x0123_abcd, false);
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

        #[test]
        fn enables_opus_when_audio_enabled() {
            let args = build_server_args(0x0123_abcd, true);
            assert!(args.contains(&"audio=true".to_owned()));
            assert!(args.contains(&"audio_codec=opus".to_owned()));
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

    mod server_path {
        use super::*;

        #[test]
        fn locates_server_jar_in_macos_app_bundle_resources() {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir().join(format!("mirror_server_bundle_{nanos}"));
            let macos_dir = root.join("MirrorAnyDevice.app/Contents/MacOS");
            let res_jar = root
                .join("MirrorAnyDevice.app/Contents/Resources")
                .join(SCRCPY_SERVER_FILENAME);
            fs::create_dir_all(&macos_dir).unwrap();
            fs::create_dir_all(res_jar.parent().unwrap()).unwrap();
            fs::write(&res_jar, b"jar").unwrap();

            let resolved = resolve_server_path_from(None, Some(&macos_dir));
            let _ = fs::remove_dir_all(&root);
            assert_eq!(resolved, res_jar);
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

    mod reconnect {
        use super::*;

        #[test]
        fn backoff_delay_caps_at_15s_and_stops_after_max_attempts() {
            let expected = [1, 2, 4, 8, 15];
            let actual: Vec<u64> = (1..=5)
                .map(|attempt| backoff_delay(attempt).unwrap().as_secs())
                .collect();
            assert_eq!(actual, expected);
            assert_eq!(backoff_delay(0), None);
            assert_eq!(backoff_delay(MAX_RECONNECT_ATTEMPTS + 1), None);
        }

        #[test]
        fn server_error_is_retryable_rejects_fatal_errors() {
            assert!(!ServerError::Cancelled.is_retryable());
            assert!(
                !ServerError::ServerJarNotFound {
                    path: PathBuf::from("missing.jar")
                }
                .is_retryable()
            );
            assert!(
                !ServerError::ChecksumMismatch {
                    path: PathBuf::from("bad.jar"),
                    expected: "abc",
                    actual: "def".to_owned(),
                }
                .is_retryable()
            );
        }

        #[test]
        fn server_error_is_retryable_allows_transient_connection_errors() {
            assert!(
                ServerError::AcceptTimeout {
                    timeout_secs: 15,
                    logs: String::new(),
                }
                .is_retryable()
            );
            assert!(
                ServerError::ExitedEarly {
                    status: Some(1),
                    logs: String::new(),
                }
                .is_retryable()
            );
        }

        #[test]
        fn should_reset_attempts_only_after_healthy_duration() {
            assert!(!should_reset_attempts(None));
            assert!(!should_reset_attempts(Some(Instant::now())));
            assert!(should_reset_attempts(
                Instant::now().checked_sub(Duration::from_secs(HEALTHY_SESSION_RESET_SECS))
            ));
        }

        #[test]
        fn wait_or_cancel_wakes_immediately_on_cancel_signal() {
            let pair = Arc::new((Mutex::new(false), Condvar::new()));
            let bg = Arc::clone(&pair);
            let handle = thread::spawn(move || {
                thread::sleep(Duration::from_millis(20));
                let (lock, cv) = &*bg;
                *lock.lock().unwrap() = true;
                cv.notify_all();
            });

            let start = Instant::now();
            let cancelled = wait_or_cancel(&pair, Duration::from_secs(10));
            let _ = handle.join();

            assert!(cancelled);
            assert!(start.elapsed() < Duration::from_secs(1));
        }
    }
}
