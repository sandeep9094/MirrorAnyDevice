use std::time::Instant;

use eframe::egui;
use mirror_core::adb::DeviceStatus;
use mirror_core::audio;

use crate::components::TOP_BAR_H;
use crate::components::pills::{
    draw_audio_switch_pill, draw_refresh_button, draw_theme_pill_button,
};
use crate::errors::remaining_seconds;
use crate::models::{StreamState, UiAction};
use crate::theme::{AppPalette, BORDER_WIDTH, CONTROL_RADIUS, ThemeMode};

/// Borrowed view model passed to the top toolbar.
pub struct TopBarState<'a> {
    pub stream_state: &'a StreamState,
    pub device_status: &'a DeviceStatus,
    pub device_count: usize,
    pub status_tooltip: &'a str,
    pub last_log: Option<&'a str>,
    pub audio_on: bool,
    pub theme_mode: ThemeMode,
}

/// Draws the fixed-height top toolbar and optional sub-status line.
#[must_use]
pub fn show(ui: &mut egui::Ui, palette: &AppPalette, state: &TopBarState<'_>) -> Option<UiAction> {
    let mut action = None;
    let is_idle = *state.stream_state == StreamState::Idle;

    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), TOP_BAR_H),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if is_idle {
                if draw_refresh_button(ui, palette) {
                    action = Some(UiAction::RefreshDevices);
                }
                let count_label = match state.device_count {
                    0 => "No devices".to_owned(),
                    1 => "1 device".to_owned(),
                    n => format!("{n} devices"),
                };
                ui.label(
                    egui::RichText::new(count_label)
                        .size(12.0)
                        .color(palette.text_secondary),
                );
            } else {
                let stopping = *state.stream_state == StreamState::Stopping;
                let label = if stopping { "Stopping..." } else { "Stop" };
                let stop_btn = egui::Button::new(egui::RichText::new(label).size(12.0))
                    .fill(palette.surface)
                    .stroke(egui::Stroke::new(BORDER_WIDTH, palette.border))
                    .corner_radius(egui::CornerRadius::same(CONTROL_RADIUS))
                    .min_size(egui::vec2(52.0, TOP_BAR_H));
                if ui.add_enabled(!stopping, stop_btn).clicked() {
                    action = Some(UiAction::StopMirroring);
                }
                draw_status_pill(
                    ui,
                    palette,
                    state.stream_state,
                    state.device_status,
                    state.status_tooltip,
                );
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if draw_theme_pill_button(ui, state.theme_mode, palette) {
                    action = Some(UiAction::CycleTheme);
                }

                let audio_enabled = is_idle && audio::AUDIO_COMPILED_IN;
                let tip = if audio_enabled {
                    "Forward device audio to desktop (mutes phone speaker while mirroring)"
                } else {
                    "Disconnect to change audio forwarding"
                };
                if draw_audio_switch_pill(ui, state.audio_on, audio_enabled, palette, tip) {
                    action = Some(UiAction::ToggleAudio);
                }
            });
        },
    );

    draw_substatus(ui, palette, state.stream_state, state.last_log);
    action
}

fn draw_substatus(
    ui: &mut egui::Ui,
    palette: &AppPalette,
    stream_state: &StreamState,
    last_log: Option<&str>,
) {
    if let StreamState::Connected {
        device_name,
        width,
        height,
    } = stream_state
    {
        ui.small(
            egui::RichText::new(format!("{device_name} · {width}×{height} · H.264"))
                .color(palette.text_secondary),
        );
    } else if let StreamState::Reconnecting {
        attempt,
        max_attempts,
        next_retry_at,
    } = stream_state
    {
        let secs = remaining_seconds(*next_retry_at, Instant::now());
        ui.small(
            egui::RichText::new(format!(
                "Reconnecting (Attempt {attempt}/{max_attempts}) · Next attempt in {secs}s"
            ))
            .color(palette.warning),
        );
    } else if let Some(log) = last_log
        && *stream_state == StreamState::Starting
    {
        ui.small(egui::RichText::new(log).color(palette.text_secondary));
    }
}

fn draw_status_pill(
    ui: &mut egui::Ui,
    palette: &AppPalette,
    stream_state: &StreamState,
    device_status: &DeviceStatus,
    tooltip: &str,
) {
    let dot_color = match (stream_state, device_status) {
        (StreamState::Connected { .. }, _) | (StreamState::Idle, DeviceStatus::Ready(_)) => {
            palette.android_green
        }
        (StreamState::Reconnecting { .. } | StreamState::Starting, _)
        | (
            StreamState::Idle,
            DeviceStatus::Unauthorized(_) | DeviceStatus::Offline(_) | DeviceStatus::Other(_),
        ) => palette.warning,
        _ => palette.text_muted,
    };
    let short_status = match stream_state {
        StreamState::Connected { .. } => "Connected".to_owned(),
        StreamState::Starting => "Starting".to_owned(),
        StreamState::Reconnecting { .. } => "Reconnecting".to_owned(),
        StreamState::Stopping => "Stopping".to_owned(),
        StreamState::Idle => match device_status {
            DeviceStatus::None => "No device".to_owned(),
            DeviceStatus::Ready(d) => d.display_label(),
            DeviceStatus::Unauthorized(_) => "Unauthorized".to_owned(),
            DeviceStatus::Offline(_) => "Offline".to_owned(),
            DeviceStatus::Other(_) => "Unavailable".to_owned(),
            DeviceStatus::Multiple(devices) => format!("{} devices", devices.len()),
        },
    };
    egui::Frame::NONE
        .fill(palette.surface_hover)
        .stroke(egui::Stroke::new(BORDER_WIDTH, palette.border))
        .corner_radius(egui::CornerRadius::same(14))
        .inner_margin(egui::Margin::symmetric(10, 0))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(0.0, TOP_BAR_H),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let (dot_rect, _) =
                        ui.allocate_exact_size(egui::vec2(6.0, 6.0), egui::Sense::hover());
                    ui.painter()
                        .circle_filled(dot_rect.center(), 3.0, dot_color);
                    ui.label(
                        egui::RichText::new(short_status)
                            .size(12.0)
                            .color(palette.text_secondary),
                    );
                },
            );
        })
        .response
        .on_hover_text(tooltip);
}
