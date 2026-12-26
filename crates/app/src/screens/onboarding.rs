use eframe::egui;

use crate::models::UiAction;
use crate::theme::{AppPalette, BORDER_WIDTH, CARD_RADIUS, CONTROL_RADIUS};

/// Draws the centered 3-step USB debugging onboarding screen.
#[must_use]
pub fn show(
    ui: &mut egui::Ui,
    palette: &AppPalette,
    app_icon: Option<&egui::TextureHandle>,
    has_devices: bool,
) -> Option<UiAction> {
    let mut action = None;

    ui.vertical_centered(|ui| {
        let top_pad = ((ui.available_height() - 450.0) * 0.42).max(20.0);
        ui.add_space(top_pad);

        if let Some(icon_tex) = app_icon {
            ui.add(
                egui::Image::new((icon_tex.id(), egui::vec2(64.0, 64.0)))
                    .corner_radius(egui::CornerRadius::same(14)),
            );
            ui.add_space(16.0);
        }

        ui.label(
            egui::RichText::new("Connect your Android device")
                .size(20.0)
                .strong()
                .color(palette.text_primary),
        );
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new("Mirror Device screen over USB - No app needed on phone.")
                .size(13.0)
                .color(palette.text_secondary),
        );
        ui.add_space(22.0);

        let card_width = (ui.available_width() - 48.0).clamp(240.0, 348.0);
        egui::Frame::NONE
            .fill(palette.surface)
            .stroke(egui::Stroke::new(BORDER_WIDTH, palette.border))
            .corner_radius(egui::CornerRadius::same(CARD_RADIUS))
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(card_width);
                ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                    draw_step_row(
                        ui,
                        palette,
                        "1",
                        "Plug in your phone",
                        "Use a USB data cable to connect your Android device.",
                    );
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);
                    draw_step_row(
                        ui,
                        palette,
                        "2",
                        "Enable USB debugging",
                        "Open Developer options → turn on USB debugging.",
                    );
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);
                    draw_step_row(
                        ui,
                        palette,
                        "3",
                        "Allow USB authorization",
                        "Tap Allow on the RSA prompt on your phone.",
                    );
                });
            });

        ui.add_space(18.0);
        let refresh_btn = egui::Button::new(
            egui::RichText::new("Refresh devices")
                .color(palette.brand_blue_text)
                .strong(),
        )
        .fill(palette.surface)
        .stroke(egui::Stroke::new(BORDER_WIDTH, palette.border))
        .corner_radius(egui::CornerRadius::same(CONTROL_RADIUS));
        if ui.add(refresh_btn).clicked() {
            action = Some(UiAction::RefreshDevices);
        }
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new("Auto-checking when you click Refresh or reconnect")
                .size(11.5)
                .color(palette.text_muted),
        );

        if has_devices {
            ui.add_space(10.0);
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new("Back to available devices")
                            .size(12.0)
                            .color(palette.brand_blue_text),
                    )
                    .frame(false),
                )
                .clicked()
            {
                action = Some(UiAction::SetShowUsbGuide(false));
            }
        }
    });

    action
}

fn draw_step_row(
    ui: &mut egui::Ui,
    palette: &AppPalette,
    number: &str,
    title: &str,
    description: &str,
) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let (badge_rect, _) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::hover());
        ui.painter()
            .circle_filled(badge_rect.center(), 12.0, palette.brand_blue);
        ui.painter().text(
            badge_rect.center(),
            egui::Align2::CENTER_CENTER,
            number,
            egui::FontId::proportional(12.5),
            egui::Color32::WHITE,
        );

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                egui::RichText::new(title)
                    .size(13.5)
                    .strong()
                    .color(palette.text_primary),
            );
            ui.add(
                egui::Label::new(
                    egui::RichText::new(description)
                        .size(12.0)
                        .color(palette.text_secondary),
                )
                .wrap(),
            );
        });
    });
}
