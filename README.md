# MirrorAnyDevice

Open-source Android screen mirroring desktop app built with Rust, `egui`/`eframe` (`wgpu` backend), `ffmpeg-next`, and the official pinned `scrcpy-server` `v5.0.1`.

No APK is installed on the phone. MirrorAnyDevice uses USB debugging (`adb`) to push `scrcpy-server-v5.0.1` to `/data/local/tmp/scrcpy-server.jar` and streams H.264 video over `adb reverse`.

## Platform support

- [x] **macOS (Apple Silicon / arm64)** — built, linted, unit-tested, live USB mirroring verified, and packaged (`.app` + `.dmg`)
- [ ] **macOS (Intel / x86_64)** — not yet tested or packaged
- [ ] **Windows** — portable `.exe` packaging script, `icon.ico`/PE metadata, and CI workflow added (awaiting Windows runner test)
- [ ] **Linux** — portable `.tar.gz` packaging script and CI workflow added (awaiting Linux runner test)

## Feature checklist

- [x] **Phase 1:** Core USB mirroring (`adb` discovery & bundled Platform-Tools, verified `scrcpy-server v5.0.1`, H.264 stream demuxing, `egui`/`eframe` UI, rotation, and clean shutdown)
- [x] **Phase 2:** Hardware video decoding (`VideoToolbox`, `D3D11VA`, `VAAPI`) with software fallback (`VideoToolbox` + fallback verified on macOS; `D3D11VA`/`VAAPI` untested on target OSes)
- [x] **Phase 3:** Touch, scroll, keyboard input injection, rotation, and device control icons (`Back`, `Home`, `Recents`, `Power`, `Vol+`, `Vol-`, `Rotate`)
- [x] **Phase 4:** Automatic reconnect and error recovery (exponential backoff, live countdown, auto status refresh, and user-friendly errors)
- [x] **Phase 5:** Audio forwarding (Opus decoding, `cpal` playback, pre-connect desktop `Audio` toggle)
- [ ] **Phase 6:** OS packaging (macOS `.app`/`.dmg` verified; Windows `.zip` & Linux `.tar.gz` scripts + CI workflow added), code signing / notarization hooks, and multi-device mirroring (deferred)

## Workspace layout

- `crates/core`: `adb`, `audio`, `server` session orchestration, `protocol` demuxer/control encoder, and `decoder` (no UI dependencies).
- `crates/app`: `eframe`/`egui` desktop window and texture renderer.
- `scripts/fetch-server.sh`: downloads `scrcpy-server-v5.0.1` from the official GitHub release and verifies its SHA-256 checksum.
- `scripts/fetch-adb.sh`: downloads pinned Google Android Platform-Tools (`r37.0.4`) for the current OS, verifies its SHA-1 checksum, and extracts `adb` (plus required DLLs on Windows) into `assets/platform-tools/`.
- `scripts/package-macos.sh` / `scripts/package-linux.sh` / `scripts/package-windows.ps1`: self-contained desktop bundle scripts (`Mirror Any Device.app`/`.dmg`, Linux `.tar.gz`, Windows `.zip`).
- `.github/workflows/ci.yml`: macOS, Linux, and Windows check/test/package CI and tag-based release publishing.

## Prerequisites

### macOS

```bash
brew install ffmpeg pkg-config
```

*(You do not need to install `adb` separately if you run `./scripts/fetch-adb.sh` below. If you prefer your own SDK `adb`, set `ANDROID_HOME` or `ADB_PATH`.)*

### Linux (Debian / Ubuntu)

```bash
sudo apt install ffmpeg libavcodec-dev libavformat-dev libavutil-dev libswresample-dev libswscale-dev libasound2-dev pkg-config libclang-dev
```

*(If ALSA headers are unavailable on Linux, build video-only with `cargo build --no-default-features`.)*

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

Note: `ffmpeg-next` currently links dynamically against system FFmpeg `9.1.x` (features: `codec`, `format`, `software-resampling`, `software-scaling`). If you upgrade or downgrade FFmpeg locally, ensure the installed `libavcodec` / `libavformat` / `libavutil` / `libswresample` / `libswscale` versions are compatible with `ffmpeg-next = "9.1.0"`.

## License

License will be added on GitHub. (Ensure `license` in `Cargo.toml` matches the chosen license.)
