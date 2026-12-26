use eframe::egui;
use mirror_core::adb::{Device, DeviceState};

use crate::theme::{AppPalette, BORDER_WIDTH, CARD_RADIUS, CONTROL_RADIUS};

/// Draws a single device card in the Available Devices list.
/// Returns `true` when the user clicks `Connect` on a ready device.
#[must_use]
pub fn show(ui: &mut egui::Ui, palette: &AppPalette, device: &Device, card_width: f32) -> bool {
    let is_ready = device.is_ready();
    let (dot_color, pill_fill, pill_text, badge_text, hint) = badge_style(&device.state, palette);
    let transport = if device.serial.contains(':') {
        "TCP"
    } else {
        "USB"
    };
    let mut clicked = false;

    egui::Frame::NONE
        .fill(palette.surface)
        .stroke(egui::Stroke::new(BORDER_WIDTH, palette.border))
        .corner_radius(egui::CornerRadius::same(CARD_RADIUS))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width((card_width - 28.0).max(180.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                draw_phone_icon(ui, palette, dot_color);

                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(
                            egui::RichText::new(device.model.as_deref().unwrap_or(&device.serial))
                                .size(13.5)
                                .strong()
                                .color(palette.text_primary),
                        );
                        egui::Frame::NONE
                            .fill(pill_fill)
                            .corner_radius(egui::CornerRadius::same(12))
                            .inner_margin(egui::Margin::symmetric(6, 2))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(badge_text).size(10.5).color(pill_text),
                                );
                            });
                    });
                    ui.label(
                        egui::RichText::new(format!("{transport} · {}", device.serial))
                            .monospace()
                            .size(11.0)
                            .color(palette.text_secondary),
                    );
                });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let btn = if is_ready {
                        egui::Button::new(
                            egui::RichText::new("Connect")
                                .color(egui::Color32::WHITE)
                                .strong(),
                        )
                        .fill(palette.brand_blue)
                        .stroke(egui::Stroke::NONE)
                        .corner_radius(egui::CornerRadius::same(CONTROL_RADIUS))
                        .min_size(egui::vec2(76.0, 30.0))
                    } else {
                        egui::Button::new("Connect")
                            .corner_radius(egui::CornerRadius::same(CONTROL_RADIUS))
                            .min_size(egui::vec2(76.0, 30.0))
                    };
                    if ui.add_enabled(is_ready, btn).clicked() {
                        clicked = true;
                    }
                });
            });

            if let Some(note) = hint {
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(note)
                            .size(11.5)
                            .color(palette.text_secondary),
                    )
                    .wrap(),
                );
            }
        });

    clicked
}

fn draw_phone_icon(ui: &mut egui::Ui, palette: &AppPalette, dot_color: egui::Color32) {
    let (phone_rect, _) = ui.allocate_exact_size(egui::vec2(38.0, 38.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(phone_rect, 8.0, palette.surface_hover);
    let body = egui::Rect::from_center_size(phone_rect.center(), egui::vec2(14.0, 22.0));
    painter.rect_stroke(
        body,
        3.0,
        egui::Stroke::new(1.5, palette.text_secondary),
        egui::StrokeKind::Inside,
    );
    painter.circle_filled(
        egui::pos2(phone_rect.right() - 4.0, phone_rect.top() + 4.0),
        4.0,
        dot_color,
    );
}

fn badge_style<'a>(
    state: &'a DeviceState,
    palette: &AppPalette,
) -> (
    egui::Color32,
    egui::Color32,
    egui::Color32,
    &'a str,
    Option<&'static str>,
) {
    match state {
        DeviceState::Ready => (
            palette.android_green,
            palette.ready_badge_bg,
            palette.ready_badge_fg,
            "Ready",
            None,
        ),
        DeviceState::Unauthorized => (
            palette.warning,
            palette.warning_badge_bg,
            palette.warning,
            "Unauthorized",
            Some("Tap Allow on the USB debugging prompt on your phone."),
        ),
        DeviceState::Offline => (
            palette.warning,
            palette.warning_badge_bg,
            palette.warning,
            "Offline",
            Some("Reconnect the USB cable or toggle USB debugging off and back on."),
        ),
        DeviceState::Other(s) => (
            palette.text_muted,
            palette.surface_hover,
            palette.text_secondary,
            s.as_str(),
            Some("Boot Android normally with USB debugging enabled."),
        ),
    }
}
