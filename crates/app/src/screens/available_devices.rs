use eframe::egui;
use mirror_core::adb::Device;

use crate::components::device_card;
use crate::models::UiAction;
use crate::theme::AppPalette;

/// Draws the horizontally centered Available Devices card list.
#[must_use]
pub fn show(
    ui: &mut egui::Ui,
    palette: &AppPalette,
    app_icon: Option<&egui::TextureHandle>,
    devices: &[&Device],
) -> Option<UiAction> {
    let mut action = None;
    let pad_x = 24.0;
    let card_width = (ui.available_width() - pad_x * 2.0).clamp(240.0, 420.0);
    let side_pad = ((ui.available_width() - card_width) * 0.5).max(pad_x);

    ui.add_space(28.0);
    ui.horizontal(|ui| {
        ui.add_space(side_pad);
        ui.vertical(|ui| {
            ui.set_width(card_width);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if let Some(icon_tex) = app_icon {
                    ui.add(
                        egui::Image::new((icon_tex.id(), egui::vec2(28.0, 28.0)))
                            .corner_radius(egui::CornerRadius::same(7)),
                    );
                }
                ui.label(
                    egui::RichText::new("Available devices")
                        .size(18.0)
                        .strong()
                        .color(palette.text_primary),
                );
            });
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("Choose a connected Android device to start mirroring.")
                    .size(13.0)
                    .color(palette.text_secondary),
            );
            ui.add_space(18.0);

            egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for device in devices {
                        if device_card::show(ui, palette, device, card_width) {
                            action = Some(UiAction::ConnectDevice(device.serial.clone()));
                        }
                        ui.add_space(10.0);
                    }
                });

            ui.add_space(8.0);
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new("Don't see your device? View USB setup guide")
                            .size(12.0)
                            .color(palette.brand_blue_text),
                    )
                    .frame(false),
                )
                .clicked()
            {
                action = Some(UiAction::SetShowUsbGuide(true));
            }
        });
    });

    action
}
