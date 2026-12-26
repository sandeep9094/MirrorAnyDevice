//! Locate the `adb` executable, inspect connected devices, and execute `adb` commands.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use thiserror::Error;

const DEVICES_HEADER: &str = "List of devices attached";

/// Errors returned while locating or invoking `adb`.
#[derive(Debug, Error)]
pub enum AdbError {
    /// No `adb` binary was found in `ADB_PATH`, bundled paths, `ANDROID_HOME`, or `PATH`.
    #[error(
        "Could not locate adb. Checked ADB_PATH, bundled platform-tools, ANDROID_HOME, and PATH."
    )]
    NotFound,

    /// `ADB_PATH` was set, but does not point to an existing file.
    #[error("ADB_PATH is set to '{path}', which does not exist or is not a file.")]
    InvalidAdbPath {
        /// The invalid path configured in `ADB_PATH`.
        path: PathBuf,
    },

    /// Spawning the `adb` process failed at the OS level.
    #[error("Failed to run '{adb} {args}': {source}")]
    SpawnFailed {
        /// Path to the `adb` executable that was invoked.
        adb: PathBuf,
        /// Human-readable command arguments.
        args: String,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },

    /// The `adb` process exited with a non-zero status code.
    #[error("adb command '{args}' failed (exit {status:?}): {stderr}")]
    CommandFailed {
        /// Human-readable command arguments.
        args: String,
        /// Process exit code, or `None` if terminated by signal.
        status: Option<i32>,
        /// Captured stderr (or stdout when stderr is empty).
        stderr: String,
    },
}

impl AdbError {
    /// Return `true` when retrying this ADB error on the same device may succeed.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::NotFound | Self::InvalidAdbPath { .. } | Self::SpawnFailed { .. } => false,
            Self::CommandFailed { stderr, .. } => {
                !stderr.to_ascii_lowercase().contains("unauthorized")
            }
        }
    }
}

/// Connection state reported by `adb devices -l`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceState {
    /// Device is authorized and ready for USB debugging (`device`).
    Ready,
    /// Host RSA key has not been accepted on the device (`unauthorized`).
    Unauthorized,
    /// Device connection is offline (`offline`).
    Offline,
    /// Any other state string reported by `adb` (for example `recovery` or `sideload`).
    Other(String),
}

impl DeviceState {
    fn from_adb_token(token: &str) -> Self {
        match token {
            "device" => Self::Ready,
            "unauthorized" => Self::Unauthorized,
            "offline" => Self::Offline,
            other => Self::Other(other.to_owned()),
        }
    }

    /// Return a short lowercase label describing this device state.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Ready => "ready",
            Self::Unauthorized => "unauthorized",
            Self::Offline => "offline",
            Self::Other(s) => s.as_str(),
        }
    }
}

/// Metadata for a single device listed by `adb devices -l`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Unique ADB serial number (or `host:port` for TCP/IP devices).
    pub serial: String,
    /// Current ADB connection state.
    pub state: DeviceState,
    /// Optional `model:` property reported by `adb devices -l`.
    pub model: Option<String>,
    /// Optional `product:` property reported by `adb devices -l`.
    pub product: Option<String>,
    /// Optional `transport_id:` property reported by `adb devices -l`.
    pub transport_id: Option<String>,
}

impl Device {
    /// Return `true` when the device is authorized and ready for mirroring.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.state == DeviceState::Ready
    }

    /// Format a user-facing label combining model (when present) and serial.
    #[must_use]
    pub fn display_label(&self) -> String {
        match &self.model {
            Some(model) => format!("{} ({})", model.replace('_', " "), self.serial),
            None => self.serial.clone(),
        }
    }
}

/// Classification of the attached device list for UI presentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceStatus {
    /// No Android devices are currently attached.
    None,
    /// Exactly one device is attached and it is unauthorized.
    Unauthorized(Device),
    /// Exactly one device is attached and it is offline.
    Offline(Device),
    /// Exactly one device is attached and it is ready.
    Ready(Device),
    /// Exactly one device is attached in an unrecognized state (e.g. `recovery`).
    Other(Device),
    /// Two or more devices are attached; the caller must choose one.
    Multiple(Vec<Device>),
}

/// Classify a parsed list of devices into a single [`DeviceStatus`].
#[must_use]
pub fn classify_devices(devices: Vec<Device>) -> DeviceStatus {
    match devices.len() {
        0 => DeviceStatus::None,
        1 => {
            let Some(device) = devices.into_iter().next() else {
                return DeviceStatus::None;
            };
            match device.state {
                DeviceState::Ready => DeviceStatus::Ready(device),
                DeviceState::Unauthorized => DeviceStatus::Unauthorized(device),
                DeviceState::Offline => DeviceStatus::Offline(device),
                DeviceState::Other(_) => DeviceStatus::Other(device),
            }
        }
        _ => DeviceStatus::Multiple(devices),
    }
}

fn adb_binary_name() -> &'static str {
    if cfg!(windows) { "adb.exe" } else { "adb" }
}

fn bundled_adb_candidates(binary_name: &str) -> Vec<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    bundled_adb_candidates_from(exe_dir.as_deref(), binary_name)
}

fn bundled_adb_candidates_from(exe_dir: Option<&Path>, binary_name: &str) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = exe_dir {
        candidates.push(dir.join(binary_name));
        candidates.push(dir.join("platform-tools").join(binary_name));
        // macOS .app bundle layout: Contents/MacOS/mirror-app -> Contents/Resources/...
        if let Some(contents_dir) = dir.parent() {
            candidates.push(
                contents_dir
                    .join("Resources")
                    .join("platform-tools")
                    .join(binary_name),
            );
            candidates.push(contents_dir.join("Resources").join(binary_name));
        }
    }
    candidates.push(Path::new("assets").join("platform-tools").join(binary_name));
    candidates
}

/// Locate the `adb` executable checking `ADB_PATH`, bundled `platform-tools`,
/// `ANDROID_HOME`, and then `PATH`.
///
/// # Errors
/// - Returns [`AdbError::InvalidAdbPath`] if `ADB_PATH` is set to a missing or non-file path.
/// - Returns [`AdbError::NotFound`] if no `adb` executable is found in any checked location.
pub fn locate_adb() -> Result<PathBuf, AdbError> {
    let binary_name = adb_binary_name();
    let bundled = bundled_adb_candidates(binary_name);
    locate_adb_from(
        std::env::var_os("ADB_PATH").as_deref(),
        &bundled,
        std::env::var_os("ANDROID_HOME").as_deref(),
        std::env::var_os("PATH").as_deref(),
        binary_name,
    )
}

fn locate_adb_from(
    adb_path: Option<&OsStr>,
    bundled_candidates: &[PathBuf],
    android_home: Option<&OsStr>,
    path_env: Option<&OsStr>,
    binary_name: &str,
) -> Result<PathBuf, AdbError> {
    if let Some(raw) = adb_path
        && !raw.is_empty()
    {
        let path = PathBuf::from(raw);
        if path.is_file() {
            return Ok(path);
        }
        return Err(AdbError::InvalidAdbPath { path });
    }

    for candidate in bundled_candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }

    if let Some(home) = android_home
        && !home.is_empty()
    {
        let candidate = Path::new(home).join("platform-tools").join(binary_name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            let candidate = dir.join(binary_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    Err(AdbError::NotFound)
}

/// Parse the stdout of `adb devices -l` into structured [`Device`] entries.
///
/// Blank lines, `* ` daemon notices, and any lines before `List of devices attached`
/// are ignored.
///
/// # Examples
///
/// ```
/// use mirror_core::adb::{parse_devices_output, DeviceState};
///
/// let output = "List of devices attached\nABC123\tdevice model:Pixel_8\n";
/// let devices = parse_devices_output(output);
/// assert_eq!(devices.len(), 1);
/// assert_eq!(devices[0].state, DeviceState::Ready);
/// ```
#[must_use]
pub fn parse_devices_output(output: &str) -> Vec<Device> {
    let mut devices = Vec::new();
    let mut saw_header = false;
    let has_header = output.contains(DEVICES_HEADER);

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("* ") {
            continue;
        }
        if line == DEVICES_HEADER {
            saw_header = true;
            continue;
        }
        // Ignore preamble lines emitted before the header (e.g. daemon startup notices).
        if has_header && !saw_header {
            continue;
        }

        let mut tokens = line.split_whitespace();
        let (Some(serial), Some(state_token)) = (tokens.next(), tokens.next()) else {
            continue;
        };

        let mut model = None;
        let mut product = None;
        let mut transport_id = None;

        for token in tokens {
            if let Some(val) = token.strip_prefix("model:") {
                model = Some(val.to_owned());
            } else if let Some(val) = token.strip_prefix("product:") {
                product = Some(val.to_owned());
            } else if let Some(val) = token.strip_prefix("transport_id:") {
                transport_id = Some(val.to_owned());
            }
        }

        devices.push(Device {
            serial: serial.to_owned(),
            state: DeviceState::from_adb_token(state_token),
            model,
            product,
            transport_id,
        });
    }

    devices
}

/// Thin wrapper around an `adb` executable path.
#[derive(Debug, Clone)]
pub struct AdbClient {
    path: PathBuf,
}

impl AdbClient {
    /// Locate `adb` using [`locate_adb`] and construct a client.
    ///
    /// # Errors
    /// Propagates any error returned by [`locate_adb`].
    pub fn locate() -> Result<Self, AdbError> {
        Ok(Self {
            path: locate_adb()?,
        })
    }

    /// Construct a client pointing at an explicit `adb` executable path.
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Return the path to the underlying `adb` executable.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn command(&self) -> Command {
        Command::new(&self.path)
    }

    fn run_checked(&self, mut cmd: Command, args_display: String) -> Result<Output, AdbError> {
        let output = cmd.output().map_err(|source| AdbError::SpawnFailed {
            adb: self.path.clone(),
            args: args_display.clone(),
            source,
        })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            let detail = if stderr.is_empty() {
                String::from_utf8_lossy(&output.stdout).trim().to_owned()
            } else {
                stderr
            };
            return Err(AdbError::CommandFailed {
                args: args_display,
                status: output.status.code(),
                stderr: detail,
            });
        }

        Ok(output)
    }

    fn run(&self, args: &[&str]) -> Result<Output, AdbError> {
        let mut cmd = self.command();
        cmd.args(args);
        self.run_checked(cmd, args.join(" "))
    }

    /// Run `adb devices -l` and return the parsed device list.
    ///
    /// # Errors
    /// Returns [`AdbError::SpawnFailed`] or [`AdbError::CommandFailed`] if `adb` fails.
    pub fn list_devices(&self) -> Result<Vec<Device>, AdbError> {
        let output = self.run(&["devices", "-l"])?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(parse_devices_output(&stdout))
    }

    /// Query `adb devices -l` and classify the result into a [`DeviceStatus`].
    ///
    /// # Errors
    /// Propagates any error returned by [`Self::list_devices`].
    pub fn device_status(&self) -> Result<DeviceStatus, AdbError> {
        Ok(classify_devices(self.list_devices()?))
    }

    /// Push `local_path` to `remote_path` on the given device serial.
    ///
    /// # Errors
    /// Returns [`AdbError::SpawnFailed`] or [`AdbError::CommandFailed`] if `adb push` fails.
    pub fn push(&self, serial: &str, local_path: &Path, remote_path: &str) -> Result<(), AdbError> {
        let mut cmd = self.command();
        cmd.args(["-s", serial, "push"])
            .arg(local_path)
            .arg(remote_path);
        let args_display = format!("-s {serial} push {} {remote_path}", local_path.display());
        self.run_checked(cmd, args_display)?;
        Ok(())
    }

    /// Create an `adb reverse` mapping from `localabstract:<device_socket_name>` to `tcp:<local_port>`.
    ///
    /// # Errors
    /// Returns [`AdbError::SpawnFailed`] or [`AdbError::CommandFailed`] if `adb reverse` fails.
    pub fn reverse(
        &self,
        serial: &str,
        device_socket_name: &str,
        local_port: u16,
    ) -> Result<(), AdbError> {
        let remote = format!("localabstract:{device_socket_name}");
        let local = format!("tcp:{local_port}");
        self.run(&["-s", serial, "reverse", &remote, &local])?;
        Ok(())
    }

    /// Remove an `adb reverse` mapping for `localabstract:<device_socket_name>`.
    ///
    /// # Errors
    /// Returns [`AdbError::SpawnFailed`] or [`AdbError::CommandFailed`] if `adb reverse --remove` fails.
    pub fn reverse_remove(&self, serial: &str, device_socket_name: &str) -> Result<(), AdbError> {
        let remote = format!("localabstract:{device_socket_name}");
        self.run(&["-s", serial, "reverse", "--remove", &remote])?;
        Ok(())
    }

    /// Spawn `adb -s <serial> shell <shell_args...>` with piped stdout and stderr.
    ///
    /// # Errors
    /// Returns [`AdbError::SpawnFailed`] if spawning the `adb` process fails.
    pub fn spawn_shell(&self, serial: &str, shell_args: &[String]) -> Result<Child, AdbError> {
        self.command()
            .args(["-s", serial, "shell"])
            .args(shell_args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| AdbError::SpawnFailed {
                adb: self.path.clone(),
                args: format!("-s {serial} shell {}", shell_args.join(" ")),
                source,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct LocateFixture {
        root: PathBuf,
        explicit_adb: PathBuf,
        bundled_adb: PathBuf,
        sdk_dir: PathBuf,
        sdk_adb: PathBuf,
        path_dir: PathBuf,
        path_adb: PathBuf,
    }

    impl LocateFixture {
        fn new(label: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir().join(format!("mirror_adb_test_{label}_{nanos}"));
            let explicit_adb = root.join("explicit_adb");
            let bundled_adb = root.join("bundled").join("adb");
            let sdk_dir = root.join("sdk");
            let sdk_adb = sdk_dir.join("platform-tools").join("adb");
            let path_dir = root.join("path_bin");
            let path_adb = path_dir.join("adb");

            fs::create_dir_all(bundled_adb.parent().unwrap()).unwrap();
            fs::create_dir_all(sdk_adb.parent().unwrap()).unwrap();
            fs::create_dir_all(&path_dir).unwrap();
            fs::write(&explicit_adb, b"").unwrap();
            fs::write(&bundled_adb, b"").unwrap();
            fs::write(&sdk_adb, b"").unwrap();
            fs::write(&path_adb, b"").unwrap();

            Self {
                root,
                explicit_adb,
                bundled_adb,
                sdk_dir,
                sdk_adb,
                path_dir,
                path_adb,
            }
        }
    }

    impl Drop for LocateFixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    mod parse_devices_output {
        use super::*;

        #[test]
        fn returns_empty_list_when_no_devices_attached() {
            let output = "List of devices attached\n\n";
            assert_eq!(parse_devices_output(output), Vec::<Device>::new());
        }

        #[test]
        fn skips_daemon_startup_notices_and_handles_crlf() {
            let output = concat!(
                "* daemon not running; starting now at tcp:5037\r\n",
                "* daemon started successfully\r\n",
                "List of devices attached\r\n",
                "R5CW123456A            device usb:1-1 product:dm1q model:SM_S911B device:dm1q transport_id:1\r\n",
            );

            let devices = parse_devices_output(output);
            assert_eq!(
                devices,
                vec![Device {
                    serial: "R5CW123456A".to_owned(),
                    state: DeviceState::Ready,
                    model: Some("SM_S911B".to_owned()),
                    product: Some("dm1q".to_owned()),
                    transport_id: Some("1".to_owned()),
                }]
            );
        }

        #[test]
        fn parses_unauthorized_offline_and_unknown_states() {
            let output = concat!(
                "List of devices attached\n",
                "UNAUTH123              unauthorized usb:2-1 transport_id:4\n",
                "emulator-5554          offline transport_id:5\n",
                "REC999                 recovery usb:2-2 transport_id:6\n",
            );

            let states: Vec<DeviceState> = parse_devices_output(output)
                .into_iter()
                .map(|d| d.state)
                .collect();
            assert_eq!(
                states,
                vec![
                    DeviceState::Unauthorized,
                    DeviceState::Offline,
                    DeviceState::Other("recovery".to_owned()),
                ]
            );
        }

        #[test]
        fn parses_tcpip_device_without_metadata() {
            let output = "List of devices attached\n192.168.1.42:5555\tdevice\n";
            let devices = parse_devices_output(output);
            assert_eq!(devices[0].display_label(), "192.168.1.42:5555");
        }
    }

    mod classify_devices {
        use super::*;

        fn device_with_state(serial: &str, state: DeviceState) -> Device {
            Device {
                serial: serial.to_owned(),
                state,
                model: None,
                product: None,
                transport_id: None,
            }
        }

        #[test]
        fn returns_none_when_empty() {
            assert_eq!(classify_devices(Vec::new()), DeviceStatus::None);
        }

        #[test]
        fn returns_ready_for_single_ready_device() {
            let dev = device_with_state("S1", DeviceState::Ready);
            assert_eq!(
                classify_devices(vec![dev.clone()]),
                DeviceStatus::Ready(dev)
            );
        }

        #[test]
        fn returns_unauthorized_for_single_unauthorized_device() {
            let dev = device_with_state("S1", DeviceState::Unauthorized);
            assert_eq!(
                classify_devices(vec![dev.clone()]),
                DeviceStatus::Unauthorized(dev)
            );
        }

        #[test]
        fn returns_offline_for_single_offline_device() {
            let dev = device_with_state("S1", DeviceState::Offline);
            assert_eq!(
                classify_devices(vec![dev.clone()]),
                DeviceStatus::Offline(dev)
            );
        }

        #[test]
        fn returns_other_for_single_recovery_device() {
            let dev = device_with_state("S1", DeviceState::Other("recovery".to_owned()));
            assert_eq!(
                classify_devices(vec![dev.clone()]),
                DeviceStatus::Other(dev)
            );
        }

        #[test]
        fn returns_multiple_when_more_than_one_device() {
            let list = vec![
                device_with_state("S1", DeviceState::Ready),
                device_with_state("S2", DeviceState::Unauthorized),
            ];
            assert_eq!(classify_devices(list.clone()), DeviceStatus::Multiple(list));
        }
    }

    mod locate_adb_from {
        use super::*;

        #[test]
        fn prefers_adb_path_over_bundled_android_home_and_path() {
            let fx = LocateFixture::new("explicit");
            let path_env = std::env::join_paths([&fx.path_dir]).unwrap();

            let found = locate_adb_from(
                Some(fx.explicit_adb.as_os_str()),
                std::slice::from_ref(&fx.bundled_adb),
                Some(fx.sdk_dir.as_os_str()),
                Some(path_env.as_os_str()),
                "adb",
            )
            .unwrap();
            assert_eq!(found, fx.explicit_adb);
        }

        #[test]
        fn prefers_bundled_adb_over_android_home_and_path() {
            let fx = LocateFixture::new("bundled");
            let path_env = std::env::join_paths([&fx.path_dir]).unwrap();

            let found = locate_adb_from(
                None,
                std::slice::from_ref(&fx.bundled_adb),
                Some(fx.sdk_dir.as_os_str()),
                Some(path_env.as_os_str()),
                "adb",
            )
            .unwrap();
            assert_eq!(found, fx.bundled_adb);
        }

        #[test]
        fn prefers_android_home_over_path() {
            let fx = LocateFixture::new("android_home");
            let path_env = std::env::join_paths([&fx.path_dir]).unwrap();

            let found = locate_adb_from(
                None,
                &[],
                Some(fx.sdk_dir.as_os_str()),
                Some(path_env.as_os_str()),
                "adb",
            )
            .unwrap();
            assert_eq!(found, fx.sdk_adb);
        }

        #[test]
        fn falls_back_to_path() {
            let fx = LocateFixture::new("path");
            let path_env = std::env::join_paths([&fx.path_dir]).unwrap();

            let found =
                locate_adb_from(None, &[], None, Some(path_env.as_os_str()), "adb").unwrap();
            assert_eq!(found, fx.path_adb);
        }

        #[test]
        fn returns_invalid_adb_path_when_explicit_path_missing() {
            let fx = LocateFixture::new("missing_explicit");
            let path_env = std::env::join_paths([&fx.path_dir]).unwrap();

            let err = locate_adb_from(
                Some(fx.root.join("missing").as_os_str()),
                std::slice::from_ref(&fx.bundled_adb),
                Some(fx.sdk_dir.as_os_str()),
                Some(path_env.as_os_str()),
                "adb",
            )
            .unwrap_err();
            assert!(
                matches!(err, AdbError::InvalidAdbPath { .. }),
                "expected InvalidAdbPath, got {err:?}"
            );
        }

        #[test]
        fn returns_not_found_when_no_location_is_set() {
            let err = locate_adb_from(None, &[], None, None, "adb").unwrap_err();
            assert!(
                matches!(err, AdbError::NotFound),
                "expected NotFound, got {err:?}"
            );
        }

        #[test]
        fn finds_adb_inside_macos_app_bundle_resources() {
            let fx = LocateFixture::new("app_bundle");
            let macos_dir = fx.root.join("MirrorAnyDevice.app/Contents/MacOS");
            let res_adb = fx
                .root
                .join("MirrorAnyDevice.app/Contents/Resources/platform-tools/adb");
            fs::create_dir_all(&macos_dir).unwrap();
            fs::create_dir_all(res_adb.parent().unwrap()).unwrap();
            fs::write(&res_adb, b"").unwrap();

            let candidates = bundled_adb_candidates_from(Some(&macos_dir), "adb");
            let found = locate_adb_from(None, &candidates, None, None, "adb").unwrap();
            assert_eq!(found, res_adb);
        }
    }

    mod is_retryable {
        use super::*;

        #[test]
        fn returns_false_for_missing_adb_binary() {
            assert!(!AdbError::NotFound.is_retryable());
        }

        #[test]
        fn returns_false_when_device_is_unauthorized() {
            let err = AdbError::CommandFailed {
                args: "-s ABC shell".to_owned(),
                status: Some(1),
                stderr: "error: device unauthorized.".to_owned(),
            };
            assert!(!err.is_retryable());
        }

        #[test]
        fn returns_true_for_transient_device_offline_error() {
            let err = AdbError::CommandFailed {
                args: "-s ABC shell".to_owned(),
                status: Some(1),
                stderr: "error: device 'ABC' not found".to_owned(),
            };
            assert!(err.is_retryable());
        }
    }
}
