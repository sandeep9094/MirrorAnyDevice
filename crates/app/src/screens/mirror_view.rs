use eframe::egui;
use mirror_core::adb::DeviceStatus;
use mirror_core::server::MirrorSession;

use crate::input::{fit_aspect, handle_pointer_and_scroll};
use crate::models::StreamState;
use crate::theme::AppPalette;

/// Renders the live mirrored video frame when available, or a centered status placeholder.
pub fn show_video(
    ui: &mut egui::Ui,
    tex: &egui::TextureHandle,
    screen_dims: Option<(u16, u16)>,
    session: Option<&MirrorSession>,
    pointer_down: &mut bool,
) {
    let (avail_rect, response) =
        ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
    let target_size = fit_aspect(avail_rect.size(), tex.resolution());
    let image_rect = egui::Rect::from_center_size(avail_rect.center(), target_size);
    ui.put(image_rect, egui::Image::new((tex.id(), target_size)));

    if let (Some(dims), Some(session)) = (screen_dims, session) {
        handle_pointer_and_scroll(ui, &response, image_rect, dims, session, pointer_down);
    } else {
        *pointer_down = false;
    }
}

/// Renders the centered connecting/reconnecting/waiting placeholder screen.
pub fn show_placeholder(
    ui: &mut egui::Ui,
    palette: &AppPalette,
    app_icon: Option<&egui::TextureHandle>,
    stream_state: &StreamState,
    device_status: &DeviceStatus,
) {
    ui.vertical_centered(|ui| {
        let top_pad = ((ui.available_height() - 190.0) * 0.42).max(24.0);
        ui.add_space(top_pad);

        if let Some(icon_tex) = app_icon {
            ui.add(
                egui::Image::new((icon_tex.id(), egui::vec2(64.0, 64.0)))
                    .corner_radius(egui::CornerRadius::same(14)),
            );
            ui.add_space(16.0);
        }

        ui.label(
            egui::RichText::new(stream_state.placeholder_heading())
                .size(18.0)
                .strong()
                .color(palette.text_primary),
        );
        ui.add_space(8.0);
        let msg_w = (ui.available_width() - 64.0).clamp(220.0, 340.0);
        ui.allocate_ui(egui::vec2(msg_w, 0.0), |ui| {
            ui.label(
                egui::RichText::new(stream_state.placeholder_message(device_status))
                    .size(13.0)
                    .color(palette.text_secondary),
            );
        });
    });
}
