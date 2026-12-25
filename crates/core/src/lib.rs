//! Core library for Android screen mirroring via `scrcpy-server` `v5.0.1`.
//!
//! Provides UI-independent modules for:
//! - [`adb`]: locating `adb`, inspecting devices, and managing tunnels/commands.
//! - [`audio`]: decoding `scrcpy` Opus audio streams and playing them back via `cpal`.
//! - [`server`]: verifying and pushing `scrcpy-server`, launching `app_process`, and running video/audio/control sessions.
//! - [`protocol`]: parsing `scrcpy v5.0.1` video/audio framing and encoding client-to-device control messages.
//! - [`decoder`]: hardware-accelerated and software H.264 decoding into RGBA via `ffmpeg-next`.

#![deny(missing_docs)]

pub mod adb;
pub mod audio;
pub mod decoder;
pub mod protocol;
pub mod server;
