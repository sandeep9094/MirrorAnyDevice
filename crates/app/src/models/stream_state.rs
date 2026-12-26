use std::time::Instant;

use mirror_core::adb::DeviceStatus;

use crate::errors::remaining_seconds;

/// Current lifecycle state of the mirroring stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamState {
    Idle,
    Starting,
    Connected {
        device_name: String,
        width: u32,
        height: u32,
    },
    Reconnecting {
        attempt: u32,
        max_attempts: u32,
        next_retry_at: Instant,
    },
    Stopping,
}

impl StreamState {
    /// Returns the video dimensions as `(u16, u16)` when connected.
    #[must_use]
    pub fn connected_dimensions(&self) -> Option<(u16, u16)> {
        if let Self::Connected { width, height, .. } = self {
            Some((
                u16::try_from(*width).unwrap_or(u16::MAX),
                u16::try_from(*height).unwrap_or(u16::MAX),
            ))
        } else {
            None
        }
    }

    /// Returns a concise heading for non-checklist placeholder views.
    #[must_use]
    pub const fn placeholder_heading(&self) -> &'static str {
        match self {
            Self::Starting => "Starting mirroring...",
            Self::Stopping => "Stopping session...",
            Self::Reconnecting { .. } => "Reconnecting...",
            Self::Connected { .. } => "Waiting for video frame...",
            Self::Idle => "No device connected",
        }
    }

    /// Returns the body message shown on placeholder states.
    #[must_use]
    pub fn placeholder_message(&self, device_status: &DeviceStatus) -> String {
        match self {
            Self::Starting => "Starting scrcpy-server and waiting for video...".to_owned(),
            Self::Stopping => "Stopping mirror session...".to_owned(),
            Self::Reconnecting {
                attempt,
                max_attempts,
                next_retry_at,
            } => {
                let secs = remaining_seconds(*next_retry_at, Instant::now());
                format!(
                    "Connection interrupted — Reconnecting (Attempt {attempt}/{max_attempts})\nNext attempt in {secs}s"
                )
            }
            Self::Connected { .. } => "Waiting for first video frame...".to_owned(),
            Self::Idle => match device_status {
                DeviceStatus::None => {
                    "Connect an Android device with USB debugging enabled, then click Refresh."
                        .to_owned()
                }
                DeviceStatus::Unauthorized(_) => {
                    "Accept the USB debugging authorization prompt on your phone, then click Refresh."
                        .to_owned()
                }
                DeviceStatus::Offline(_) => {
                    "Device is offline. Reconnect the USB cable and click Refresh.".to_owned()
                }
                DeviceStatus::Other(_) => {
                    "Device is not in normal USB debugging mode. Boot Android and click Refresh."
                        .to_owned()
                }
                DeviceStatus::Ready(_) | DeviceStatus::Multiple(_) => {
                    "Select a ready device and click Connect to mirror.".to_owned()
                }
            },
        }
    }
}
