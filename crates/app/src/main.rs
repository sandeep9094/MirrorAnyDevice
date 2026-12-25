use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use eframe::egui;
use mirror_core::adb::{AdbClient, Device, DeviceStatus};
use mirror_core::audio;
use mirror_core::decoder::LatestFrame;
use mirror_core::protocol::{
    BUTTON_PRIMARY, ControlMessage, KeyAction, POINTER_ID_GENERIC_FINGER, TouchAction, keycode,
};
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
    Reconnecting {
        attempt: u32,
        max_attempts: u32,
        next_retry_at: Instant,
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
    audio_enabled: bool,
    pointer_down: bool,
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
            audio_enabled: false,
            pointer_down: false,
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
                    SessionEvent::DecoderBackend(_) | SessionEvent::AudioUnavailable(_) => {}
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

    fn placeholder_message(&self) -> String {
        match &self.stream_state {
            StreamState::Starting => "Starting scrcpy-server and waiting for video...".to_owned(),
            StreamState::Stopping => "Stopping mirror session...".to_owned(),
            StreamState::Reconnecting {
                attempt,
                max_attempts,
                next_retry_at,
            } => {
                let secs = remaining_seconds(*next_retry_at, Instant::now());
                format!(
                    "Connection interrupted — Reconnecting (Attempt {attempt}/{max_attempts})\nNext attempt in {secs}s"
                )
            }
            StreamState::Connected { .. } => "Waiting for first video frame...".to_owned(),
            StreamState::Idle => match &self.device_status {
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
                    "Select a ready device and click Start to mirror.".to_owned()
                }
            },
        }
    }

    fn draw_top_bar(&mut self, ui: &mut egui::Ui) {
        let is_idle = self.stream_state == StreamState::Idle;
        let can_start = is_idle && self.selected_device().is_some_and(Device::is_ready);

        ui.horizontal(|ui| {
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

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(is_idle && audio::AUDIO_COMPILED_IN, |ui| {
                    let tip = if !audio::AUDIO_COMPILED_IN {
                        "Audio support was disabled when building the app."
                    } else if is_idle {
                        "Forward device audio to desktop (mutes phone speaker while mirroring)"
                    } else {
                        "Disconnect to change audio forwarding"
                    };
                    ui.checkbox(&mut self.audio_enabled, "Audio")
                        .on_disabled_hover_text(tip)
                        .on_hover_text(tip);
                });
            });
        });

        if let StreamState::Connected {
            device_name,
            width,
            height,
        } = &self.stream_state
        {
            ui.small(format!("{device_name} · {width}×{height} · H.264"));
        } else if let StreamState::Reconnecting {
            attempt,
            max_attempts,
            next_retry_at,
        } = &self.stream_state
        {
            let secs = remaining_seconds(*next_retry_at, Instant::now());
            ui.small(format!(
                "Reconnecting (Attempt {attempt}/{max_attempts}) · Next attempt in {secs}s"
            ));
        } else if let Some(log) = &self.last_log
            && self.stream_state == StreamState::Starting
        {
            ui.small(log);
        }
    }

    fn connected_dimensions(&self) -> Option<(u16, u16)> {
        if let StreamState::Connected { width, height, .. } = self.stream_state {
            Some((
                u16::try_from(width).unwrap_or(u16::MAX),
                u16::try_from(height).unwrap_or(u16::MAX),
            ))
        } else {
            None
        }
    }

    fn draw_device_controls(&self, ui: &mut egui::Ui) {
        let can_control =
            matches!(self.stream_state, StreamState::Connected { .. }) && self.session.is_some();

        ui.add_enabled_ui(can_control, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(6.0);
                if draw_icon_button(ui, ControlIcon::Back, "Back")
                    && let Some(session) = &self.session
                {
                    let _ = session.press_key(keycode::BACK);
                }
                if draw_icon_button(ui, ControlIcon::Home, "Home")
                    && let Some(session) = &self.session
                {
                    let _ = session.press_key(keycode::HOME);
                }
                if draw_icon_button(ui, ControlIcon::Recents, "Recents")
                    && let Some(session) = &self.session
                {
                    let _ = session.press_key(keycode::APP_SWITCH);
                }

                ui.separator();

                if draw_icon_button(ui, ControlIcon::Power, "Power")
                    && let Some(session) = &self.session
                {
                    let _ = session.press_key(keycode::POWER);
                }
                if draw_icon_button(ui, ControlIcon::VolumeUp, "Volume Up")
                    && let Some(session) = &self.session
                {
                    let _ = session.press_key(keycode::VOLUME_UP);
                }
                if draw_icon_button(ui, ControlIcon::VolumeDown, "Volume Down")
                    && let Some(session) = &self.session
                {
                    let _ = session.press_key(keycode::VOLUME_DOWN);
                }

                ui.separator();

                if draw_icon_button(ui, ControlIcon::Rotate, "Rotate screen")
                    && let Some(session) = &self.session
                {
                    let _ = session.send_control(ControlMessage::RotateDevice);
                }
            });
        });
    }

    fn handle_pointer_and_scroll(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        image_rect: egui::Rect,
    ) {
        let Some((screen_width, screen_height)) = self.connected_dimensions() else {
            self.pointer_down = false;
            return;
        };
        let Some(session) = &self.session else {
            self.pointer_down = false;
            return;
        };

        let (primary_pressed, primary_down, primary_released, interact_pos, hover_pos, scroll) = ui
            .input(|i| {
                (
                    i.pointer.primary_pressed(),
                    i.pointer.primary_down(),
                    i.pointer.primary_released(),
                    i.pointer.interact_pos(),
                    i.pointer.hover_pos(),
                    i.smooth_scroll_delta,
                )
            });

        if primary_pressed
            && let Some(pos) = interact_pos
            && image_rect.contains(pos)
            && response.hovered()
        {
            let (x, y) = map_point_to_device(pos, image_rect, screen_width, screen_height);
            self.pointer_down = true;
            let _ = session.send_control(ControlMessage::InjectTouch {
                action: TouchAction::Down,
                pointer_id: POINTER_ID_GENERIC_FINGER,
                x,
                y,
                screen_width,
                screen_height,
                pressure: 0xFFFF,
                action_button: BUTTON_PRIMARY,
                buttons: BUTTON_PRIMARY,
            });
        } else if self.pointer_down
            && primary_down
            && let Some(pos) = interact_pos
        {
            let (x, y) = map_point_to_device(pos, image_rect, screen_width, screen_height);
            let _ = session.send_control(ControlMessage::InjectTouch {
                action: TouchAction::Move,
                pointer_id: POINTER_ID_GENERIC_FINGER,
                x,
                y,
                screen_width,
                screen_height,
                pressure: 0xFFFF,
                action_button: 0,
                buttons: BUTTON_PRIMARY,
            });
        }

        if self.pointer_down && (primary_released || !primary_down) {
            self.pointer_down = false;
            let pos = interact_pos.unwrap_or_else(|| image_rect.center());
            let (x, y) = map_point_to_device(pos, image_rect, screen_width, screen_height);
            let _ = session.send_control(ControlMessage::InjectTouch {
                action: TouchAction::Up,
                pointer_id: POINTER_ID_GENERIC_FINGER,
                x,
                y,
                screen_width,
                screen_height,
                pressure: 0,
                action_button: BUTTON_PRIMARY,
                buttons: 0,
            });
        }

        if scroll != egui::Vec2::ZERO
            && let Some(pos) = hover_pos
            && image_rect.contains(pos)
        {
            let (x, y) = map_point_to_device(pos, image_rect, screen_width, screen_height);
            let _ = session.send_control(ControlMessage::InjectScroll {
                x,
                y,
                screen_width,
                screen_height,
                hscroll: (scroll.x / 120.0).clamp(-1.0, 1.0),
                vscroll: (scroll.y / 120.0).clamp(-1.0, 1.0),
                buttons: 0,
            });
        }
    }

    fn handle_keyboard(&self, ctx: &egui::Context) {
        if !matches!(self.stream_state, StreamState::Connected { .. }) {
            return;
        }
        let Some(session) = &self.session else {
            return;
        };

        let events = ctx.input(|i| i.events.clone());
        for event in events {
            match event {
                egui::Event::Text(text) if !text.is_empty() => {
                    let _ = session.send_control(ControlMessage::InjectText(text));
                }
                egui::Event::Key {
                    key,
                    pressed,
                    repeat,
                    modifiers,
                    ..
                } => {
                    if let Some(code) = map_egui_key(key) {
                        let _ = session.send_control(ControlMessage::InjectKeycode {
                            action: if pressed {
                                KeyAction::Down
                            } else {
                                KeyAction::Up
                            },
                            keycode: code,
                            repeat: u32::from(repeat),
                            meta_state: map_modifiers(modifiers),
                        });
                    }
                }
                _ => {}
            }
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

        egui::Panel::right("device_controls")
            .exact_size(46.0)
            .show(ui, |ui| {
                self.draw_device_controls(ui);
            });

        if self.error_message.is_some() {
            let mut dismiss_error = false;
            egui::Panel::bottom("error_snackbar").show(ui, |ui| {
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
                                .max_height(140.0)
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
                }
            });
            if dismiss_error {
                self.error_message = None;
            }
        }

        if matches!(self.stream_state, StreamState::Reconnecting { .. }) {
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        self.handle_keyboard(&ctx);

        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(tex) = &self.video_texture {
                let (avail_rect, response) =
                    ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
                let target_size = fit_aspect(avail_rect.size(), tex.resolution());
                let image_rect = egui::Rect::from_center_size(avail_rect.center(), target_size);
                ui.put(image_rect, egui::Image::new((tex.id(), target_size)));
                self.handle_pointer_and_scroll(ui, &response, image_rect);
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

#[derive(Clone, Copy)]
enum ControlIcon {
    Back,
    Home,
    Recents,
    Power,
    VolumeUp,
    VolumeDown,
    Rotate,
}

fn draw_icon_button(ui: &mut egui::Ui, icon: ControlIcon, tooltip: &str) -> bool {
    let desired = egui::vec2(30.0, 30.0);
    let (rect, response) = ui.allocate_exact_size(desired, egui::Sense::click());
    let visuals = ui.style().interact(&response);

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, 6.0, visuals.bg_fill);
        if response.hovered() || response.has_focus() {
            painter.rect_stroke(rect, 6.0, visuals.bg_stroke, egui::StrokeKind::Inside);
        }

        let stroke = egui::Stroke::new(1.7, visuals.fg_stroke.color);
        let c = rect.center();
        let r = 6.5;

        match icon {
            ControlIcon::Back => {
                let pts = [
                    egui::pos2(c.x - r * 0.75, c.y),
                    egui::pos2(c.x + r * 0.65, c.y - r * 0.8),
                    egui::pos2(c.x + r * 0.65, c.y + r * 0.8),
                ];
                painter.line_segment([pts[0], pts[1]], stroke);
                painter.line_segment([pts[1], pts[2]], stroke);
                painter.line_segment([pts[2], pts[0]], stroke);
            }
            ControlIcon::Home => {
                painter.circle_stroke(c, r * 0.85, stroke);
            }
            ControlIcon::Recents => {
                let sq = egui::Rect::from_center_size(c, egui::vec2(r * 1.5, r * 1.5));
                painter.rect_stroke(sq, 2.0, stroke, egui::StrokeKind::Middle);
            }
            ControlIcon::Power => {
                let arc_r = r * 0.82;
                let pts: Vec<egui::Pos2> = (0..=16_u16)
                    .map(|i| {
                        let t = f32::from(i) / 16.0;
                        let angle =
                            -std::f32::consts::FRAC_PI_2 + 0.55 + t * (std::f32::consts::TAU - 1.1);
                        egui::pos2(c.x + arc_r * angle.cos(), c.y + arc_r * angle.sin())
                    })
                    .collect();
                painter.add(egui::Shape::line(pts, stroke));
                painter.line_segment(
                    [egui::pos2(c.x, c.y - r * 0.95), egui::pos2(c.x, c.y - 0.5)],
                    stroke,
                );
            }
            ControlIcon::VolumeUp | ControlIcon::VolumeDown => {
                let speaker = [
                    egui::pos2(c.x - 6.5, c.y - 2.2),
                    egui::pos2(c.x - 3.5, c.y - 2.2),
                    egui::pos2(c.x - 0.5, c.y - 5.2),
                    egui::pos2(c.x - 0.5, c.y + 5.2),
                    egui::pos2(c.x - 3.5, c.y + 2.2),
                    egui::pos2(c.x - 6.5, c.y + 2.2),
                ];
                painter.add(egui::Shape::closed_line(speaker.to_vec(), stroke));
                let px = c.x + 4.2;
                painter.line_segment(
                    [egui::pos2(px - 2.6, c.y), egui::pos2(px + 2.6, c.y)],
                    stroke,
                );
                if matches!(icon, ControlIcon::VolumeUp) {
                    painter.line_segment(
                        [egui::pos2(px, c.y - 2.6), egui::pos2(px, c.y + 2.6)],
                        stroke,
                    );
                }
            }
            ControlIcon::Rotate => {
                let arc_r = r * 0.85;
                let pts: Vec<egui::Pos2> = (0..=14_u16)
                    .map(|i| {
                        let t = f32::from(i) / 14.0;
                        let angle = -0.3 + t * (std::f32::consts::TAU * 0.72);
                        egui::pos2(c.x + arc_r * angle.cos(), c.y + arc_r * angle.sin())
                    })
                    .collect();
                if let Some(&tip) = pts.last() {
                    painter.add(egui::Shape::line(pts, stroke));
                    painter.line_segment([tip, egui::pos2(tip.x - 3.5, tip.y - 1.5)], stroke);
                    painter.line_segment([tip, egui::pos2(tip.x + 1.5, tip.y - 3.5)], stroke);
                }
            }
        }
    }

    response.on_hover_text(tooltip).clicked()
}

fn map_point_to_device(
    pos: egui::Pos2,
    image_rect: egui::Rect,
    video_w: u16,
    video_h: u16,
) -> (i32, i32) {
    if video_w == 0 || video_h == 0 || image_rect.width() <= 0.0 || image_rect.height() <= 0.0 {
        return (0, 0);
    }
    let nx = ((pos.x - image_rect.min.x) / image_rect.width()).clamp(0.0, 1.0);
    let ny = ((pos.y - image_rect.min.y) / image_rect.height()).clamp(0.0, 1.0);
    let max_x = f32::from(video_w - 1);
    let max_y = f32::from(video_h - 1);
    #[expect(
        clippy::cast_possible_truncation,
        reason = "clamped normalized coordinate scaled by u16 - 1 fits non-negative i32"
    )]
    ((nx * max_x).round() as i32, (ny * max_y).round() as i32)
}

fn map_egui_key(key: egui::Key) -> Option<u32> {
    match key {
        egui::Key::Enter => Some(keycode::ENTER),
        egui::Key::Backspace => Some(keycode::DEL),
        egui::Key::Tab => Some(keycode::TAB),
        egui::Key::Escape => Some(keycode::BACK),
        egui::Key::Delete => Some(keycode::FORWARD_DEL),
        egui::Key::Home => Some(keycode::MOVE_HOME),
        egui::Key::End => Some(keycode::MOVE_END),
        egui::Key::ArrowUp => Some(keycode::DPAD_UP),
        egui::Key::ArrowDown => Some(keycode::DPAD_DOWN),
        egui::Key::ArrowLeft => Some(keycode::DPAD_LEFT),
        egui::Key::ArrowRight => Some(keycode::DPAD_RIGHT),
        _ => None,
    }
}

fn map_modifiers(modifiers: egui::Modifiers) -> u32 {
    let mut meta = 0_u32;
    if modifiers.shift {
        meta |= 1; // META_SHIFT_ON
    }
    if modifiers.alt {
        meta |= 2; // META_ALT_ON
    }
    if modifiers.ctrl || modifiers.command {
        meta |= 0x1000; // META_CTRL_ON
    }
    meta
}

fn friendly_error_message(raw: &str) -> &'static str {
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

fn remaining_seconds(deadline: Instant, now: Instant) -> u64 {
    let millis = deadline.saturating_duration_since(now).as_millis();
    u64::try_from(millis.div_ceil(1000)).unwrap_or(u64::MAX)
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
                audio_enabled: false,
                pointer_down: true,
            };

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
                latest_frame: Arc::new(LatestFrame::new()),
                video_texture: None,
                error_message: Some("stale error".to_owned()),
                last_log: None,
                audio_enabled: false,
                pointer_down: true,
            };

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
            assert!(
                app.placeholder_message()
                    .contains("Reconnecting (Attempt 1/5)")
            );
            assert!(!app.placeholder_message().contains("USB dropped"));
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
        fn remaining_seconds_rounds_up_partial_seconds() {
            let now = Instant::now();
            assert_eq!(remaining_seconds(now, now), 0);
            assert_eq!(remaining_seconds(now + Duration::from_millis(1), now), 1);
            assert_eq!(remaining_seconds(now + Duration::from_millis(1500), now), 2);
        }

        #[test]
        fn ended_with_error_clears_stale_ready_device_without_clearing_error() {
            let (tx, rx) = mpsc::channel();
            // Point AdbClient at a non-existent binary so device_status() fails cleanly
            // without touching the real system adb daemon.
            let stale_device = Device {
                serial: "ABC123".to_owned(),
                state: mirror_core::adb::DeviceState::Ready,
                model: Some("Pixel_8".to_owned()),
                product: None,
                transport_id: None,
            };
            let mut app = MirrorApp {
                adb: Some(AdbClient::new(std::path::PathBuf::from(
                    "/nonexistent_adb_for_test",
                ))),
                device_status: DeviceStatus::Ready(stale_device),
                selected_serial: Some("ABC123".to_owned()),
                stream_state: StreamState::Connected {
                    device_name: "Pixel".to_owned(),
                    width: 1080,
                    height: 2400,
                },
                session: None,
                event_rx: Some(rx),
                latest_frame: Arc::new(LatestFrame::new()),
                video_texture: None,
                error_message: None,
                last_log: None,
                audio_enabled: false,
                pointer_down: false,
            };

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
    }

    mod error_messages {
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
    }

    mod coordinate_mapping {
        use super::*;

        #[test]
        fn maps_corners_center_and_clamps_out_of_bounds() {
            let rect = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), egui::vec2(200.0, 400.0));
            assert_eq!(
                map_point_to_device(egui::pos2(100.0, 50.0), rect, 720, 1280),
                (0, 0)
            );
            assert_eq!(
                map_point_to_device(egui::pos2(200.0, 250.0), rect, 720, 1280),
                (360, 640)
            );
            assert_eq!(
                map_point_to_device(egui::pos2(400.0, 600.0), rect, 720, 1280),
                (719, 1279)
            );
            assert_eq!(
                map_point_to_device(egui::pos2(0.0, 0.0), rect, 720, 1280),
                (0, 0)
            );
        }
    }
}
