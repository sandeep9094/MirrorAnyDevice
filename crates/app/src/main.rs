use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

use eframe::egui;
use mirror_core::adb::{AdbClient, Device, DeviceStatus};
use mirror_core::decoder::LatestFrame;
use mirror_core::server::{MirrorSession, SessionEvent, default_server_path};

fn load_app_icon() -> Option<egui::IconData> {
    eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/icon.png")).ok()
}

fn main() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("MirrorAnyDevice")
        .with_inner_size([520.0, 880.0])
        .with_min_inner_size([360.0, 480.0]);
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "MirrorAnyDevice",
        options,
        Box::new(|cc| Ok(Box::new(MirrorApp::new(cc)))),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum StreamState {
    Idle,
    Starting,
    Connected {
        device_name: String,
        width: u32,
        height: u32,
    },
    Stopping,
}

struct MirrorApp {
    adb: Option<AdbClient>,
    device_status: DeviceStatus,
    selected_serial: Option<String>,
    stream_state: StreamState,
    session: Option<MirrorSession>,
    event_rx: Option<Receiver<SessionEvent>>,
    latest_frame: Arc<LatestFrame>,
    video_texture: Option<egui::TextureHandle>,
    error_message: Option<String>,
    last_log: Option<String>,
    decoder_backend: Option<&'static str>,
}

impl MirrorApp {
    fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let mut app = Self {
            adb: None,
            device_status: DeviceStatus::None,
            selected_serial: None,
            stream_state: StreamState::Idle,
            session: None,
            event_rx: None,
            latest_frame: Arc::new(LatestFrame::new()),
            video_texture: None,
            error_message: None,
            last_log: None,
            decoder_backend: None,
        };
        app.refresh_devices();
        app
    }

    fn refresh_devices(&mut self) {
        let adb = match AdbClient::locate() {
            Ok(client) => client,
            Err(err) => {
                self.adb = None;
                self.device_status = DeviceStatus::None;
                self.selected_serial = None;
                self.error_message = Some(err.to_string());
                return;
            }
        };

        match adb.device_status() {
            Ok(status) => {
                self.error_message = None;
                self.sync_selected_device(&status);
                self.device_status = status;
                self.adb = Some(adb);
            }
            Err(err) => {
                self.adb = Some(adb);
                self.device_status = DeviceStatus::None;
                self.selected_serial = None;
                self.error_message = Some(format!("Failed to list devices: {err}"));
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

        // Ensure any previous session is fully cleaned up first.
        if let Some(mut old) = self.session.take() {
            old.stop();
        }

        self.error_message = None;
        self.last_log = None;
        self.decoder_backend = None;
        self.latest_frame.clear();
        self.video_texture = None;
        self.stream_state = StreamState::Starting;

        let (tx, rx) = mpsc::channel();
        let frame_ctx = ctx.clone();
        let event_ctx = ctx.clone();
        let latest_frame = Arc::clone(&self.latest_frame);
        let server_path = default_server_path();

        match MirrorSession::start(
            adb,
            device.serial,
            server_path,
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
                self.error_message = Some(format!("Failed to start mirroring session: {err}"));
            }
        }
    }

    fn request_stop(&mut self) {
        if let Some(session) = &self.session {
            session.request_stop();
            self.stream_state = StreamState::Stopping;
            self.video_texture = None;
            self.latest_frame.clear();
        }
    }

    fn poll_events(&mut self) {
        let mut ended = false;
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
                        self.stream_state = StreamState::Connected {
                            device_name,
                            width,
                            height,
                        };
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
                    SessionEvent::Log(line) => {
                        self.last_log = Some(line);
                    }
                    SessionEvent::Ended { error } => {
                        if let Some(err) = error {
                            self.error_message = Some(err);
                        }
                        self.stream_state = StreamState::Idle;
                        self.decoder_backend = None;
                        ended = true;
                    }
                }
            }
        }

        if ended {
            if let Some(mut session) = self.session.take() {
                session.stop();
            }
            self.event_rx = None;
            self.latest_frame.clear();
            self.video_texture = None;
            self.last_log = None;
            self.decoder_backend = None;
        }
    }

    fn upload_latest_frame(&mut self, ctx: &egui::Context) {
        if matches!(self.stream_state, StreamState::Idle | StreamState::Stopping) {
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

    fn placeholder_message(&self) -> &'static str {
        match &self.stream_state {
            StreamState::Starting => "Starting scrcpy-server and waiting for video...",
            StreamState::Stopping => "Stopping mirror session...",
            StreamState::Connected { .. } => "Waiting for first video frame...",
            StreamState::Idle => match &self.device_status {
                DeviceStatus::None => {
                    "Connect an Android device with USB debugging enabled, then click Refresh."
                }
                DeviceStatus::Unauthorized(_) => {
                    "Accept the USB debugging authorization prompt on your phone, then click Refresh."
                }
                DeviceStatus::Offline(_) => {
                    "Device is offline. Reconnect the USB cable and click Refresh."
                }
                DeviceStatus::Other(_) => {
                    "Device is not in normal USB debugging mode. Boot Android and click Refresh."
                }
                DeviceStatus::Ready(_) | DeviceStatus::Multiple(_) => {
                    "Select a ready device and click Start to mirror."
                }
            },
        }
    }

    fn draw_top_bar(&mut self, ui: &mut egui::Ui) {
        let is_idle = self.stream_state == StreamState::Idle;
        let can_start = is_idle && self.selected_device().is_some_and(Device::is_ready);

        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(is_idle, egui::Button::new("Refresh"))
                .clicked()
            {
                self.refresh_devices();
            }

            if is_idle {
                if ui
                    .add_enabled(can_start, egui::Button::new("Start"))
                    .clicked()
                {
                    let ctx = ui.ctx().clone();
                    self.start_mirroring(&ctx);
                }
            } else {
                let stopping = self.stream_state == StreamState::Stopping;
                let label = if stopping { "Stopping..." } else { "Stop" };
                if ui
                    .add_enabled(!stopping, egui::Button::new(label))
                    .clicked()
                {
                    self.request_stop();
                }
            }

            ui.separator();
            ui.label(self.status_summary());

            if let DeviceStatus::Multiple(devices) = &self.device_status {
                let selected_label = self.selected_device().map_or_else(
                    || "Select device".to_owned(),
                    |d| format!("{} [{}]", d.display_label(), d.state.as_str()),
                );

                ui.add_enabled_ui(is_idle, |ui| {
                    egui::ComboBox::from_id_salt("device_picker")
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for dev in devices {
                                let label =
                                    format!("{} [{}]", dev.display_label(), dev.state.as_str());
                                let is_selected =
                                    self.selected_serial.as_deref() == Some(dev.serial.as_str());
                                if ui.selectable_label(is_selected, label).clicked() {
                                    self.selected_serial = Some(dev.serial.clone());
                                }
                            }
                        });
                });
            }
        });

        if let StreamState::Connected {
            device_name,
            width,
            height,
        } = &self.stream_state
        {
            match self.decoder_backend {
                Some(backend) => ui.small(format!(
                    "{device_name} · {width}×{height} · H.264 ({backend})"
                )),
                None => ui.small(format!("{device_name} · {width}×{height} · H.264")),
            };
        } else if let Some(log) = &self.last_log
            && self.stream_state == StreamState::Starting
        {
            ui.small(log);
        }
    }
}

impl eframe::App for MirrorApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_events();
        let ctx = ui.ctx().clone();
        self.upload_latest_frame(&ctx);

        egui::Panel::top("controls").show(ui, |ui| {
            self.draw_top_bar(ui);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            let mut dismiss_error = false;
            if let Some(error) = &self.error_message {
                egui::Frame::group(ui.style())
                    .fill(egui::Color32::from_rgb(72, 24, 24))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.colored_label(egui::Color32::from_rgb(255, 190, 190), "Error");
                            if ui.button("Dismiss").clicked() {
                                dismiss_error = true;
                            }
                        });
                        egui::ScrollArea::vertical()
                            .max_height(160.0)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(error)
                                            .color(egui::Color32::from_rgb(255, 220, 220)),
                                    )
                                    .wrap(),
                                );
                            });
                    });
                ui.add_space(6.0);
            }
            if dismiss_error {
                self.error_message = None;
            }

            if let Some(tex) = &self.video_texture {
                let (avail_rect, _response) =
                    ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
                let target_size = fit_aspect(avail_rect.size(), tex.resolution());
                let image_rect = egui::Rect::from_center_size(avail_rect.center(), target_size);
                ui.put(image_rect, egui::Image::new((tex.id(), target_size)));
            } else {
                ui.centered_and_justified(|ui| {
                    ui.label(self.placeholder_message());
                });
            }
        });
    }

    fn on_exit(&mut self) {
        if let Some(mut session) = self.session.take() {
            session.stop();
        }
        self.event_rx = None;
    }
}

fn fit_aspect(available: egui::Vec2, image_size: [usize; 2]) -> egui::Vec2 {
    if image_size[0] == 0 || image_size[1] == 0 || available.x <= 0.0 || available.y <= 0.0 {
        return egui::Vec2::ZERO;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "video frame dimensions fit well within f32's 23-bit mantissa"
    )]
    let (img_w, img_h) = (image_size[0] as f32, image_size[1] as f32);
    let scale = (available.x / img_w).min(available.y / img_h);
    egui::vec2(img_w * scale, img_h * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    mod fit_aspect {
        use super::*;

        #[test]
        fn constrains_portrait_frame_by_height() {
            let fitted = fit_aspect(egui::vec2(800.0, 600.0), [600, 1200]);
            assert!((fitted.x - 300.0).abs() < 0.01 && (fitted.y - 600.0).abs() < 0.01);
        }

        #[test]
        fn constrains_landscape_frame_by_width() {
            let fitted = fit_aspect(egui::vec2(500.0, 900.0), [1280, 640]);
            assert!((fitted.x - 500.0).abs() < 0.01 && (fitted.y - 250.0).abs() < 0.01);
        }

        #[test]
        fn returns_zero_when_image_dimension_is_zero() {
            assert_eq!(
                fit_aspect(egui::vec2(500.0, 900.0), [0, 640]),
                egui::Vec2::ZERO
            );
        }
    }

    mod session_reset {
        use super::*;
        use mirror_core::decoder::VideoFrame;

        #[test]
        fn ended_event_resets_app_to_idle_and_clears_frame_state() {
            let (tx, rx) = mpsc::channel();
            let latest_frame = Arc::new(LatestFrame::new());
            latest_frame.store(VideoFrame {
                width: 4,
                height: 4,
                rgba: vec![255; 64],
                pts_us: Some(1),
            });

            let mut app = MirrorApp {
                adb: None,
                device_status: DeviceStatus::None,
                selected_serial: None,
                stream_state: StreamState::Connected {
                    device_name: "Pixel".to_owned(),
                    width: 1080,
                    height: 2400,
                },
                session: None,
                event_rx: Some(rx),
                latest_frame,
                video_texture: None,
                error_message: None,
                last_log: Some("server started".to_owned()),
                decoder_backend: Some("videotoolbox"),
            };

            tx.send(SessionEvent::Ended { error: None }).unwrap();
            app.poll_events();

            assert_eq!(app.stream_state, StreamState::Idle);
            assert!(app.event_rx.is_none());
            assert!(app.last_log.is_none());
            assert!(app.decoder_backend.is_none());
            assert!(app.video_texture.is_none());
            assert_eq!(app.latest_frame.take(), None);
        }
    }
}
