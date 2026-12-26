use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use eframe::egui;
use mirror_core::adb::{AdbClient, Device, DeviceStatus};
use mirror_core::audio;
use mirror_core::decoder::LatestFrame;
use mirror_core::protocol::ControlMessage;
use mirror_core::server::{MirrorSession, SessionEvent, default_server_path};

use crate::components::{control_rail, error_banner, status_bar, top_bar};
use crate::errors::friendly_error_message;
use crate::input::handle_keyboard;
use crate::models::{StreamState, UiAction};
use crate::screens::{available_devices, mirror_view, onboarding};
use crate::theme::{AppPalette, BORDER_WIDTH, ThemeMode, apply_theme};

/// Root desktop application state and `eframe::App` shell.
pub struct MirrorApp {
    adb: Option<AdbClient>,
    device_status: DeviceStatus,
    selected_serial: Option<String>,
    stream_state: StreamState,
    session: Option<MirrorSession>,
    event_rx: Option<Receiver<SessionEvent>>,
    latest_frame: Arc<LatestFrame>,
    video_texture: Option<egui::TextureHandle>,
    app_icon_texture: Option<egui::TextureHandle>,
    error_message: Option<String>,
    last_log: Option<String>,
    decoder_backend: Option<&'static str>,
    audio_enabled: bool,
    pointer_down: bool,
    show_usb_guide: bool,
    theme_mode: ThemeMode,
    applied_dark: Option<bool>,
}

impl MirrorApp {
    /// Creates a new `MirrorApp`, loads the embedded icon texture, applies the OS theme, and scans ADB devices.
    #[must_use]
    pub fn new(cc: &eframe::CreationContext<'_>, icon_data: Option<egui::IconData>) -> Self {
        let app_icon_texture = icon_data.map(|icon| {
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [icon.width as usize, icon.height as usize],
                &icon.rgba,
            );
            cc.egui_ctx
                .load_texture("app_icon", image, egui::TextureOptions::LINEAR)
        });

        let mut app = Self {
            adb: None,
            device_status: DeviceStatus::None,
            selected_serial: None,
            stream_state: StreamState::Idle,
            session: None,
            event_rx: None,
            latest_frame: Arc::new(LatestFrame::new()),
            video_texture: None,
            app_icon_texture,
            error_message: None,
            last_log: None,
            decoder_backend: None,
            audio_enabled: false,
            pointer_down: false,
            show_usb_guide: false,
            theme_mode: ThemeMode::System,
            applied_dark: None,
        };
        let initial_palette = AppPalette::resolve(app.theme_mode, cc.egui_ctx.system_theme());
        apply_theme(&cc.egui_ctx, initial_palette);
        app.applied_dark = Some(initial_palette.is_dark);
        app.refresh_devices();
        app
    }

    fn sync_theme(&mut self, ctx: &egui::Context) -> &'static AppPalette {
        let palette = AppPalette::resolve(self.theme_mode, ctx.system_theme());
        if self.applied_dark != Some(palette.is_dark) {
            apply_theme(ctx, palette);
            self.applied_dark = Some(palette.is_dark);
        }
        palette
    }

    fn handle_action(&mut self, action: UiAction, ctx: &egui::Context) {
        match action {
            UiAction::RefreshDevices => self.refresh_devices(),
            UiAction::ConnectDevice(serial) => self.start_device(serial, ctx),
            UiAction::StopMirroring => self.request_stop(),
            UiAction::ToggleAudio => self.audio_enabled = !self.audio_enabled,
            UiAction::CycleTheme => self.theme_mode = self.theme_mode.next(),
            UiAction::SetShowUsbGuide(show) => self.show_usb_guide = show,
            UiAction::DismissError => self.error_message = None,
            UiAction::SendKey(code) => {
                if let Some(session) = &self.session {
                    let _ = session.press_key(code);
                }
            }
            UiAction::RotateDevice => {
                if let Some(session) = &self.session {
                    let _ = session.send_control(ControlMessage::RotateDevice);
                }
            }
        }
    }

    fn refresh_devices(&mut self) {
        self.show_usb_guide = false;
        let adb = match AdbClient::locate() {
            Ok(client) => client,
            Err(err) => {
                self.adb = None;
                self.device_status = DeviceStatus::None;
                self.selected_serial = None;
                self.error_message = Some(friendly_error_message(&err.to_string()).to_owned());
                return;
            }
        };

        self.adb = Some(adb);
        self.refresh_attached_status(true);
    }

    fn refresh_attached_status(&mut self, clear_error: bool) {
        let Some(adb) = self.adb.as_ref() else {
            return;
        };
        match adb.device_status() {
            Ok(status) => {
                if clear_error {
                    self.error_message = None;
                }
                self.sync_selected_device(&status);
                self.device_status = status;
            }
            Err(err) => {
                self.device_status = DeviceStatus::None;
                self.selected_serial = None;
                if clear_error || self.error_message.is_none() {
                    self.error_message = Some(friendly_error_message(&err.to_string()).to_owned());
                }
            }
        }
    }

    fn sync_selected_device(&mut self, status: &DeviceStatus) {
        match status {
            DeviceStatus::Ready(d)
            | DeviceStatus::Unauthorized(d)
            | DeviceStatus::Offline(d)
            | DeviceStatus::Other(d) => {
                self.selected_serial = Some(d.serial.clone());
            }
            DeviceStatus::Multiple(devices) => {
                let still_present = self
                    .selected_serial
                    .as_ref()
                    .is_some_and(|sel| devices.iter().any(|d| &d.serial == sel));
                if !still_present {
                    let preferred = devices
                        .iter()
                        .find(|d| d.is_ready())
                        .or_else(|| devices.first());
                    self.selected_serial = preferred.map(|d| d.serial.clone());
                }
            }
            DeviceStatus::None => {
                self.selected_serial = None;
            }
        }
    }

    fn available_devices(&self) -> Vec<&Device> {
        match &self.device_status {
            DeviceStatus::None => Vec::new(),
            DeviceStatus::Ready(d)
            | DeviceStatus::Unauthorized(d)
            | DeviceStatus::Offline(d)
            | DeviceStatus::Other(d) => vec![d],
            DeviceStatus::Multiple(devices) => devices.iter().collect(),
        }
    }

    fn start_device(&mut self, serial: String, ctx: &egui::Context) {
        self.selected_serial = Some(serial);
        self.show_usb_guide = false;
        self.start_mirroring(ctx);
    }

    fn selected_device(&self) -> Option<&Device> {
        match &self.device_status {
            DeviceStatus::Ready(d)
            | DeviceStatus::Unauthorized(d)
            | DeviceStatus::Offline(d)
            | DeviceStatus::Other(d) => Some(d),
            DeviceStatus::Multiple(devices) => self
                .selected_serial
                .as_ref()
                .and_then(|sel| devices.iter().find(|d| &d.serial == sel))
                .or_else(|| devices.first()),
            DeviceStatus::None => None,
        }
    }

    fn start_mirroring(&mut self, ctx: &egui::Context) {
        let Some(adb) = self.adb.clone() else {
            self.error_message =
                Some("adb is not available. Check ADB_PATH, ANDROID_HOME, or PATH.".to_owned());
            return;
        };

        let Some(device) = self.selected_device().cloned() else {
            self.error_message = Some("No Android device selected.".to_owned());
            return;
        };

        if !device.is_ready() {
            self.error_message = Some(format!(
                "Device {} is {} and cannot be mirrored yet.",
                device.display_label(),
                device.state.as_str()
            ));
            return;
        }

        if let Some(mut old) = self.session.take() {
            old.stop();
        }

        self.error_message = None;
        self.last_log = None;
        self.pointer_down = false;
        self.latest_frame.clear();
        self.video_texture = None;
        self.stream_state = StreamState::Starting;

        let (tx, rx) = mpsc::channel();
        let frame_ctx = ctx.clone();
        let event_ctx = ctx.clone();
        let latest_frame = Arc::clone(&self.latest_frame);
        let server_path = default_server_path();
        let audio_enabled = self.audio_enabled && audio::AUDIO_COMPILED_IN;

        match MirrorSession::start(
            adb,
            device.serial,
            server_path,
            audio_enabled,
            latest_frame,
            move || {
                frame_ctx.request_repaint();
            },
            move |event| {
                let _ = tx.send(event);
                event_ctx.request_repaint();
            },
        ) {
            Ok(session) => {
                self.event_rx = Some(rx);
                self.session = Some(session);
            }
            Err(err) => {
                self.stream_state = StreamState::Idle;
                self.error_message = Some(friendly_error_message(&err.to_string()).to_owned());
            }
        }
    }

    fn request_stop(&mut self) {
        if let Some(session) = &self.session {
            session.request_stop();
            self.stream_state = StreamState::Stopping;
            self.video_texture = None;
            self.pointer_down = false;
            self.latest_frame.clear();
        }
    }

    fn poll_events(&mut self) {
        let mut ended = false;
        let mut pending_refresh: Option<bool> = None;
        if let Some(rx) = &self.event_rx {
            while let Ok(event) = rx.try_recv() {
                match event {
                    SessionEvent::Starting => {
                        self.stream_state = StreamState::Starting;
                    }
                    SessionEvent::Connected {
                        device_name,
                        width,
                        height,
                    } => {
                        self.error_message = None;
                        self.stream_state = StreamState::Connected {
                            device_name,
                            width,
                            height,
                        };
                        pending_refresh = Some(true);
                    }
                    SessionEvent::Resized { width, height } => {
                        if let StreamState::Connected {
                            width: cur_w,
                            height: cur_h,
                            ..
                        } = &mut self.stream_state
                        {
                            *cur_w = width;
                            *cur_h = height;
                        }
                    }
                    SessionEvent::DecoderBackend(backend) => {
                        self.decoder_backend = Some(backend);
                    }
                    SessionEvent::AudioUnavailable(_) => {}
                    SessionEvent::Reconnecting {
                        attempt,
                        max_attempts,
                        delay_secs,
                        ..
                    } => {
                        self.stream_state = StreamState::Reconnecting {
                            attempt,
                            max_attempts,
                            next_retry_at: Instant::now() + Duration::from_secs(delay_secs),
                        };
                        self.video_texture = None;
                        self.latest_frame.clear();
                        self.pointer_down = false;
                        pending_refresh = Some(false);
                    }
                    SessionEvent::Log(line) => {
                        self.last_log = Some(line);
                    }
                    SessionEvent::Ended { error } => {
                        let had_error = error.is_some();
                        if let Some(err) = error {
                            self.error_message = Some(friendly_error_message(&err).to_owned());
                        }
                        self.stream_state = StreamState::Idle;
                        if had_error {
                            pending_refresh = Some(false);
                        }
                        ended = true;
                    }
                }
            }
        }

        if let Some(clear_error) = pending_refresh {
            self.refresh_attached_status(clear_error);
        }

        if ended {
            if let Some(mut session) = self.session.take() {
                session.stop();
            }
            self.event_rx = None;
            self.latest_frame.clear();
            self.video_texture = None;
            self.last_log = None;
            self.pointer_down = false;
        }
    }

    fn upload_latest_frame(&mut self, ctx: &egui::Context) {
        if matches!(
            self.stream_state,
            StreamState::Idle | StreamState::Stopping | StreamState::Reconnecting { .. }
        ) {
            return;
        }
        let Some(frame) = self.latest_frame.take() else {
            return;
        };

        let size = [frame.width as usize, frame.height as usize];
        let image = egui::ColorImage::from_rgba_unmultiplied(size, &frame.rgba);

        match &mut self.video_texture {
            Some(tex) if tex.resolution() == size => {
                tex.set(image, egui::TextureOptions::LINEAR);
            }
            _ => {
                self.video_texture =
                    Some(ctx.load_texture("mirror_frame", image, egui::TextureOptions::LINEAR));
            }
        }
    }

    fn draw_central_content(
        &mut self,
        ui: &mut egui::Ui,
        palette: &AppPalette,
    ) -> Option<UiAction> {
        if let Some(tex) = &self.video_texture {
            let dims = self.stream_state.connected_dimensions();
            mirror_view::show_video(ui, tex, dims, self.session.as_ref(), &mut self.pointer_down);
            return None;
        }
        let devices = self.available_devices();
        let has_devices = !devices.is_empty();
        if self.stream_state == StreamState::Idle && has_devices && !self.show_usb_guide {
            available_devices::show(ui, palette, self.app_icon_texture.as_ref(), &devices)
        } else if self.stream_state == StreamState::Idle {
            onboarding::show(ui, palette, self.app_icon_texture.as_ref(), has_devices)
        } else {
            mirror_view::show_placeholder(
                ui,
                palette,
                self.app_icon_texture.as_ref(),
                &self.stream_state,
                &self.device_status,
            );
            None
        }
    }

    fn status_summary(&self) -> String {
        match &self.device_status {
            DeviceStatus::None => "No device connected".to_owned(),
            DeviceStatus::Unauthorized(d) => {
                format!(
                    "Unauthorized: {} (accept USB debugging prompt)",
                    d.display_label()
                )
            }
            DeviceStatus::Offline(d) => format!("Offline: {}", d.display_label()),
            DeviceStatus::Other(d) => {
                format!("Device {} ({})", d.display_label(), d.state.as_str())
            }
            DeviceStatus::Ready(d) => format!("Ready: {}", d.display_label()),
            DeviceStatus::Multiple(devices) => format!("{} devices connected", devices.len()),
        }
    }
}

impl eframe::App for MirrorApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_events();
        let ctx = ui.ctx().clone();
        let palette = self.sync_theme(&ctx);
        self.upload_latest_frame(&ctx);

        let mut pending_action = None;

        let bar_frame = egui::Frame::NONE
            .fill(palette.surface)
            .stroke(egui::Stroke::new(BORDER_WIDTH, palette.border))
            .inner_margin(egui::Margin::symmetric(10, 8));
        let tooltip = self.status_summary();
        let top_bar_state = top_bar::TopBarState {
            stream_state: &self.stream_state,
            device_status: &self.device_status,
            device_count: self.available_devices().len(),
            status_tooltip: &tooltip,
            last_log: self.last_log.as_deref(),
            audio_on: self.audio_enabled,
            theme_mode: self.theme_mode,
        };
        egui::Panel::top("controls")
            .frame(bar_frame)
            .show(ui, |ui| {
                if let Some(a) = top_bar::show(ui, palette, &top_bar_state) {
                    pending_action = Some(a);
                }
            });

        let footer_frame = egui::Frame::NONE
            .fill(palette.rail_bg)
            .stroke(egui::Stroke::new(BORDER_WIDTH, palette.border))
            .inner_margin(egui::Margin::symmetric(12, 6));
        egui::Panel::bottom("status_bar")
            .frame(footer_frame)
            .show(ui, |ui| {
                status_bar::show(ui, palette, self.adb.is_some(), self.decoder_backend);
            });

        let rail_frame = egui::Frame::NONE
            .fill(palette.rail_bg)
            .stroke(egui::Stroke::new(BORDER_WIDTH, palette.border))
            .inner_margin(egui::Margin::symmetric(4, 6));
        let can_control =
            matches!(self.stream_state, StreamState::Connected { .. }) && self.session.is_some();
        egui::Panel::right("device_controls")
            .exact_size(50.0)
            .frame(rail_frame)
            .show(ui, |ui| {
                if let Some(a) = control_rail::show(ui, palette, can_control) {
                    pending_action = Some(a);
                }
            });

        if let Some(error) = self.error_message.as_deref() {
            egui::Panel::bottom("error_snackbar")
                .frame(egui::Frame::NONE.inner_margin(egui::Margin::same(8)))
                .show(ui, |ui| {
                    if error_banner::show(ui, palette, error) {
                        pending_action = Some(UiAction::DismissError);
                    }
                });
        }

        if matches!(self.stream_state, StreamState::Reconnecting { .. }) {
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        if matches!(self.stream_state, StreamState::Connected { .. })
            && let Some(session) = &self.session
        {
            handle_keyboard(&ctx, session);
        }

        let canvas_frame = egui::Frame::NONE
            .fill(palette.window_bg)
            .inner_margin(egui::Margin::same(0));
        egui::CentralPanel::default()
            .frame(canvas_frame)
            .show(ui, |ui| {
                if let Some(a) = self.draw_central_content(ui, palette) {
                    pending_action = Some(a);
                }
            });

        if let Some(action) = pending_action {
            self.handle_action(action, &ctx);
        }
    }

    fn on_exit(&mut self) {
        if let Some(mut session) = self.session.take() {
            session.stop();
        }
        self.event_rx = None;
    }
}

#[cfg(test)]
mod tests {
    use mirror_core::adb::DeviceState;
    use mirror_core::decoder::VideoFrame;

    use super::*;

    fn test_app(device_status: DeviceStatus) -> MirrorApp {
        MirrorApp {
            adb: None,
            device_status,
            selected_serial: None,
            stream_state: StreamState::Idle,
            session: None,
            event_rx: None,
            latest_frame: Arc::new(LatestFrame::new()),
            video_texture: None,
            app_icon_texture: None,
            error_message: None,
            last_log: None,
            decoder_backend: None,
            audio_enabled: false,
            pointer_down: false,
            show_usb_guide: true,
            theme_mode: ThemeMode::System,
            applied_dark: None,
        }
    }

    fn test_device(serial: &str, state: DeviceState) -> Device {
        Device {
            serial: serial.to_owned(),
            state,
            model: None,
            product: None,
            transport_id: None,
        }
    }

    #[test]
    fn ended_event_resets_app_to_idle_and_clears_frame_state() {
        let (tx, rx) = mpsc::channel();
        let mut app = test_app(DeviceStatus::None);
        app.stream_state = StreamState::Connected {
            device_name: "Pixel".to_owned(),
            width: 1080,
            height: 2400,
        };
        app.event_rx = Some(rx);
        app.last_log = Some("server started".to_owned());
        app.pointer_down = true;
        app.latest_frame.store(VideoFrame {
            width: 4,
            height: 4,
            rgba: vec![255; 64],
            pts_us: Some(1),
        });

        tx.send(SessionEvent::Ended { error: None }).unwrap();
        app.poll_events();

        assert_eq!(app.stream_state, StreamState::Idle);
        assert!(app.event_rx.is_none());
        assert!(app.last_log.is_none());
        assert!(app.video_texture.is_none());
        assert!(!app.pointer_down);
        assert_eq!(app.latest_frame.take(), None);
    }

    #[test]
    fn reconnecting_and_recovered_events_update_state_cleanly() {
        let (tx, rx) = mpsc::channel();
        let mut app = test_app(DeviceStatus::None);
        app.stream_state = StreamState::Connected {
            device_name: "Pixel".to_owned(),
            width: 1080,
            height: 2400,
        };
        app.event_rx = Some(rx);
        app.error_message = Some("stale error".to_owned());
        app.pointer_down = true;

        tx.send(SessionEvent::Reconnecting {
            attempt: 1,
            max_attempts: 5,
            delay_secs: 1,
            reason: "USB dropped".to_owned(),
        })
        .unwrap();
        app.poll_events();

        assert!(matches!(
            app.stream_state,
            StreamState::Reconnecting {
                attempt: 1,
                max_attempts: 5,
                ..
            }
        ));
        let msg = app.stream_state.placeholder_message(&app.device_status);
        assert!(msg.contains("Reconnecting (Attempt 1/5)"));
        assert!(!msg.contains("USB dropped"));
        assert!(!app.pointer_down);

        tx.send(SessionEvent::Connected {
            device_name: "Pixel".to_owned(),
            width: 1080,
            height: 2400,
        })
        .unwrap();
        app.poll_events();

        assert!(matches!(app.stream_state, StreamState::Connected { .. }));
        assert!(app.error_message.is_none());
    }

    #[test]
    fn ended_with_error_clears_stale_ready_device_without_clearing_error() {
        let (tx, rx) = mpsc::channel();
        let mut app = test_app(DeviceStatus::Ready(Device {
            serial: "ABC123".to_owned(),
            state: DeviceState::Ready,
            model: Some("Pixel_8".to_owned()),
            product: None,
            transport_id: None,
        }));
        app.adb = Some(AdbClient::new(std::path::PathBuf::from(
            "/nonexistent_adb_for_test",
        )));
        app.selected_serial = Some("ABC123".to_owned());
        app.stream_state = StreamState::Connected {
            device_name: "Pixel".to_owned(),
            width: 1080,
            height: 2400,
        };
        app.event_rx = Some(rx);

        tx.send(SessionEvent::Ended {
            error: Some("adb: error: device 'ABC123' not found".to_owned()),
        })
        .unwrap();
        app.poll_events();

        assert_eq!(app.device_status, DeviceStatus::None);
        assert_eq!(app.selected_serial, None);
        assert_eq!(app.status_summary(), "No device connected");
        assert!(
            app.error_message
                .as_deref()
                .is_some_and(|m| m.starts_with("Lost connection to your Android device."))
        );
    }

    #[test]
    fn available_devices_flattens_status_variants() {
        assert_eq!(test_app(DeviceStatus::None).available_devices().len(), 0);
        assert_eq!(
            test_app(DeviceStatus::Ready(test_device("A", DeviceState::Ready)))
                .available_devices()
                .len(),
            1
        );
        assert_eq!(
            test_app(DeviceStatus::Unauthorized(test_device(
                "U",
                DeviceState::Unauthorized
            )))
            .available_devices()
            .len(),
            1
        );
        assert_eq!(
            test_app(DeviceStatus::Offline(test_device(
                "O",
                DeviceState::Offline
            )))
            .available_devices()
            .len(),
            1
        );
        assert_eq!(
            test_app(DeviceStatus::Other(test_device(
                "X",
                DeviceState::Other("recovery".to_owned())
            )))
            .available_devices()
            .len(),
            1
        );
        assert_eq!(
            test_app(DeviceStatus::Multiple(vec![
                test_device("A", DeviceState::Ready),
                test_device("B", DeviceState::Unauthorized),
            ]))
            .available_devices()
            .len(),
            2
        );
    }

    #[test]
    fn start_device_updates_selection_and_clears_usb_guide() {
        let mut app = test_app(DeviceStatus::None);
        let ctx = egui::Context::default();
        app.start_device("SER123".to_owned(), &ctx);
        assert_eq!(app.selected_serial.as_deref(), Some("SER123"));
        assert!(!app.show_usb_guide);
    }

    #[test]
    fn refresh_devices_resets_show_usb_guide() {
        let mut app = test_app(DeviceStatus::None);
        app.refresh_devices();
        assert!(!app.show_usb_guide);
    }
}
