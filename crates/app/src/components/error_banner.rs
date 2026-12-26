use eframe::egui;

use crate::theme::{AppPalette, BORDER_WIDTH, CONTROL_RADIUS};

/// Draws the dismissible themed error banner. Returns `true` when dismissed.
#[must_use]
pub fn show(ui: &mut egui::Ui, palette: &AppPalette, error: &str) -> bool {
    let mut dismiss = false;
    egui::Frame::NONE
        .fill(palette.error_bg)
        .stroke(egui::Stroke::new(BORDER_WIDTH, palette.error_border))
        .corner_radius(egui::CornerRadius::same(CONTROL_RADIUS))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(palette.error_title, "Error");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Dismiss").clicked() {
                        dismiss = true;
                    }
                });
            });
            egui::ScrollArea::vertical()
                .max_height(140.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(error).color(palette.error_text))
                            .wrap(),
                    );
                });
        });
    dismiss
}
