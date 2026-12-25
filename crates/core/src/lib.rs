//! Core library for Android screen mirroring via `scrcpy-server` `v5.0.1`.
//!
//! Provides UI-independent modules for:
//! - [`adb`]: locating `adb`, inspecting devices, and managing tunnels/commands.
//! - [`server`]: verifying and pushing `scrcpy-server`, launching `app_process`, and running sessions.
//! - [`protocol`]: parsing the `scrcpy v5.0.1` wire framing and merging H.264 config packets.
//! - [`decoder`]: hardware-accelerated and software H.264 decoding into RGBA via `ffmpeg-next`.

#![deny(missing_docs)]

pub mod adb;
pub mod decoder;
pub mod protocol;
pub mod server;
