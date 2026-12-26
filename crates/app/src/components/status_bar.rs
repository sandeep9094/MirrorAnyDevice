use eframe::egui;

use crate::theme::{AppPalette, BORDER_WIDTH};

/// Draws the bottom status strip showing ADB availability, server version, and decoder backend.
pub fn show(
    ui: &mut egui::Ui,
    palette: &AppPalette,
    adb_ready: bool,
    decoder_backend: Option<&str>,
) {
    let dot_color = if adb_ready {
        palette.android_green
    } else {
        palette.warning
    };
    let adb_label = if adb_ready {
        "ADB ready"
    } else {
        "ADB missing"
    };
    let decoder_label = decoder_backend.unwrap_or(if cfg!(target_os = "macos") {
        "VideoToolbox"
    } else if cfg!(target_os = "windows") {
        "D3D11VA"
    } else {
        "VAAPI / SW"
    });

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(6.0, 6.0), egui::Sense::hover());
        ui.painter()
            .circle_filled(dot_rect.center(), 3.0, dot_color);
        ui.label(
            egui::RichText::new(format!("{adb_label} · scrcpy v5.0.1"))
                .monospace()
                .size(11.0)
                .color(palette.text_secondary),
        );

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::Frame::NONE
                .fill(palette.surface_hover)
                .stroke(egui::Stroke::new(BORDER_WIDTH, palette.border))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(decoder_label)
                            .monospace()
                            .size(10.5)
                            .color(palette.text_secondary),
                    );
                });
        });
    });
}
