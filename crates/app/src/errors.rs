use std::time::Instant;

/// Maps low-level ADB, server, and decoder errors to user-friendly guidance.
#[must_use]
pub fn friendly_error_message(raw: &str) -> &'static str {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("unauthorized") {
        "USB debugging permission required. Check your phone screen and tap Allow on the RSA debugging prompt."
    } else if lower.contains("offline") {
        "Device went offline. Reconnect the USB cable or toggle USB debugging off and back on."
    } else if lower.contains("not found") && lower.contains("device")
        || lower.contains("disconnected")
        || lower.contains("stopped streaming")
        || lower.contains("broken pipe")
        || lower.contains("connection reset")
    {
        "Lost connection to your Android device. Make sure the USB cable is plugged in securely and USB debugging is enabled, then click Refresh."
    } else if lower.contains("timed out") || lower.contains("exited before connecting") {
        "Device did not respond in time. Unlock your phone, keep the screen on, and try starting again."
    } else if lower.contains("could not locate adb")
        || lower.contains("adb_path")
        || lower.contains("failed to run")
    {
        "ADB tool could not be started. Check your bundled platform-tools or ADB_PATH setting."
    } else if lower.contains("scrcpy-server file not found") || lower.contains("sha-256 mismatch") {
        "Required mirroring component is missing or corrupted. Run the setup scripts to restore assets."
    } else if lower.contains("video decoder") || lower.contains("ffmpeg") {
        "Video decoder encountered an error. Click Start to try again."
    } else {
        "Mirroring stopped unexpectedly. Reconnect your device and click Start to try again."
    }
}

/// Rounds the remaining duration until `deadline` up to whole seconds.
#[must_use]
pub fn remaining_seconds(deadline: Instant, now: Instant) -> u64 {
    let millis = deadline.saturating_duration_since(now).as_millis();
    u64::try_from(millis.div_ceil(1000)).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn maps_device_not_found_to_lost_connection() {
        let msg = friendly_error_message(
            "ADB error: adb command '-s 08301JEC206464 push ...' failed (exit Some(1)): adb: error: failed to get feature set: device '08301JEC206464' not found",
        );
        assert!(msg.starts_with("Lost connection to your Android device."));
    }

    #[test]
    fn maps_unauthorized_to_permission_prompt_hint() {
        let msg = friendly_error_message("adb: error: device unauthorized.");
        assert!(msg.starts_with("USB debugging permission required."));
    }

    #[test]
    fn maps_offline_to_reconnect_hint() {
        let msg = friendly_error_message("error: device offline");
        assert!(msg.starts_with("Device went offline."));
    }

    #[test]
    fn maps_timeout_to_device_not_responding() {
        let msg = friendly_error_message("Timed out waiting for scrcpy-server to connect");
        assert!(msg.starts_with("Device did not respond in time."));
    }

    #[test]
    fn maps_unknown_error_to_generic_fallback() {
        let msg = friendly_error_message("unexpected socket error 42");
        assert!(msg.starts_with("Mirroring stopped unexpectedly."));
    }

    #[test]
    fn remaining_seconds_rounds_up_partial_seconds() {
        let now = Instant::now();
        assert_eq!(remaining_seconds(now, now), 0);
        assert_eq!(remaining_seconds(now + Duration::from_millis(1), now), 1);
        assert_eq!(remaining_seconds(now + Duration::from_millis(1500), now), 2);
    }
}
