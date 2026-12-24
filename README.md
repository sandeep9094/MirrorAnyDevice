# MirrorAnyDevice

Open-source Android screen mirroring desktop app built with Rust, `egui`/`eframe` (`wgpu` backend), `ffmpeg-next`, and the official pinned `scrcpy-server` `v5.0.1`.

No APK is installed on the phone. MirrorAnyDevice uses USB debugging (`adb`) to push `scrcpy-server-v5.0.1` to `/data/local/tmp/scrcpy-server.jar` and streams H.264 video over `adb reverse`.

## Platform support

- [x] **macOS (Apple Silicon / arm64)** — built, linted, and unit-tested locally (live USB mirroring test pending)
- [ ] **macOS (Intel / x86_64)** — not yet tested or packaged
- [ ] **Windows** — code is kept portable, not yet built, tested, or packaged (`.exe` + FFmpeg/ADB DLLs)
- [ ] **Linux** — code is kept portable, not yet built, tested, or packaged (AppImage / tarball)

## Feature checklist

### Phase 1 — Core mirroring (built)
- [x] Locate `adb` automatically (`ADB_PATH` → bundled `platform-tools` → `ANDROID_HOME` → `PATH`)
- [x] Bundle pinned Google Android Platform-Tools (`r37.0.4`) via `scripts/fetch-adb.sh` with SHA-1 verification
- [x] Detect and classify device states: none, unauthorized, offline, ready, other, and multiple (with picker UI)
- [x] Fetch and verify pinned `scrcpy-server-v5.0.1` SHA-256 (`764eb6f7...53bc536`) before `adb push`
- [x] Open local TCP listener, set up `adb reverse`, launch `app_process` (video only: H.264, `max_size=1280`, `max_fps=30`), and capture server logs
- [x] Parse `scrcpy v5.0.1` wire protocol (64-byte device name, 4-byte codec ID, 12-byte session headers with resize handling, 12-byte media headers, and H.264 config packet merging)
- [x] Software-decode H.264 on a dedicated thread via `ffmpeg-next` and convert frames to RGBA
- [x] Single-window `egui`/`eframe` (`wgpu`) UI showing only the latest frame with preserved aspect ratio, `Refresh`, `Start`/`Stop`, device status, and readable scrollable error banner
- [x] Clean shutdown of socket, server process, and `adb reverse` tunnel on `Stop` or window exit
- [x] Strict workspace lints (`clippy::all`, `clippy::perf`, `clippy::pedantic`, `#![deny(missing_docs)]` in `mirror-core`), unit tests, and doc-tests
- [ ] Verify live USB mirroring, rotation, and repeated `Start`/`Stop` cycles on a real Android device

### Upcoming roadmap
- [ ] **Phase 2:** Hardware video decoding (`VideoToolbox`, `D3D11VA`, `VAAPI`) with software fallback
- [ ] **Phase 3:** Touch, scroll, keyboard input injection, and rotation controls
- [ ] **Phase 4:** Automatic reconnect and error recovery
- [ ] **Phase 5:** Audio forwarding (Opus decoding, `cpal` playback)
- [ ] **Phase 6:** Multiple simultaneous devices, OS packaging (`.dmg`, Windows installer/portable `.exe`, Linux bundle), code signing / notarization, and CI (including bundling FFmpeg shared libraries)

## Workspace layout

- `crates/core`: `adb`, `server` session orchestration, `protocol` demuxer, and `decoder` (no UI dependencies).
- `crates/app`: `eframe`/`egui` desktop window and texture renderer.
- `scripts/fetch-server.sh`: downloads `scrcpy-server-v5.0.1` from the official GitHub release and verifies its SHA-256 checksum.
- `scripts/fetch-adb.sh`: downloads pinned Google Android Platform-Tools (`r37.0.4`) for the current OS, verifies its SHA-1 checksum, and extracts `adb` (plus required DLLs on Windows) into `assets/platform-tools/`.

## Prerequisites

### macOS

```bash
brew install ffmpeg pkg-config
```

*(You do not need to install `adb` separately if you run `./scripts/fetch-adb.sh` below. If you prefer your own SDK `adb`, set `ANDROID_HOME` or `ADB_PATH`.)*

### Linux (Debian / Ubuntu)

```bash
sudo apt install ffmpeg libavcodec-dev libavformat-dev libavutil-dev libswscale-dev pkg-config libclang-dev
```

On Wayland/X11, also ensure standard `eframe`/`wgpu` development libraries and GPU drivers (Vulkan or OpenGL ES) are available.

### Windows

1. Install **FFmpeg (shared dev build with headers and `.lib` files)** matching `ffmpeg-next 9.1.x` (e.g. via `vcpkg` or a prebuilt shared-dev archive), ensure `FFMPEG_DIR` points to the root containing `include/` and `lib/`, and keep FFmpeg `.dll` files on `PATH`.
2. Ensure LLVM (`libclang.dll`) is installed and `LIBCLANG_PATH` is set if `bindgen` cannot locate it automatically.
3. Run `./scripts/fetch-adb.sh` from Git Bash / MSYS (or install Android Platform-Tools and set `ANDROID_HOME` / `ADB_PATH`).

## Setup

1. Fetch and verify the pinned `scrcpy-server` `v5.0.1` and bundled `adb`:

   ```bash
   ./scripts/fetch-server.sh
   ./scripts/fetch-adb.sh
   ```

   This writes `assets/scrcpy-server-v5.0.1` and `assets/platform-tools/` (both gitignored). On Windows, keep `AdbWinApi.dll` and `AdbWinUsbApi.dll` next to `adb.exe` when packaging. You can override paths at runtime with `SCRCPY_SERVER_PATH` and `ADB_PATH`.

2. On your Android device, enable **Developer options → USB debugging**, connect over USB, and accept the RSA authorization prompt.

## Build, run, and verify

```bash
cargo run -p mirror-app
```

Run formatting, lints, tests, and docs:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-targets
cargo test --doc --workspace
```

Note: `ffmpeg-next` currently links dynamically against system FFmpeg `9.1.x` (features: `codec`, `format`, `software-scaling`). If you upgrade or downgrade FFmpeg locally, ensure the installed `libavcodec` / `libavformat` / `libavutil` / `libswscale` versions are compatible with `ffmpeg-next = "9.1.0"`.

## License

License will be added on GitHub. (Ensure `license` in `Cargo.toml` matches the chosen license.)
