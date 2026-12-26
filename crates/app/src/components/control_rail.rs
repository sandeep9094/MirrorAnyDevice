use eframe::egui;
use mirror_core::protocol::keycode;

use crate::models::{ControlIcon, UiAction};
use crate::theme::{AppPalette, BORDER_WIDTH};

/// Draws the right vertical device control rail.
#[must_use]
pub fn show(ui: &mut egui::Ui, palette: &AppPalette, can_control: bool) -> Option<UiAction> {
    let mut action = None;

    ui.add_enabled_ui(can_control, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(10.0);
            if draw_icon_button(ui, ControlIcon::Back, "Back", can_control, palette) {
                action = Some(UiAction::SendKey(keycode::BACK));
            }
            if draw_icon_button(ui, ControlIcon::Home, "Home", can_control, palette) {
                action = Some(UiAction::SendKey(keycode::HOME));
            }
            if draw_icon_button(ui, ControlIcon::Recents, "Recents", can_control, palette) {
                action = Some(UiAction::SendKey(keycode::APP_SWITCH));
            }

            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);

            if draw_icon_button(ui, ControlIcon::Power, "Power", can_control, palette) {
                action = Some(UiAction::SendKey(keycode::POWER));
            }
            if draw_icon_button(ui, ControlIcon::VolumeUp, "Volume Up", can_control, palette) {
                action = Some(UiAction::SendKey(keycode::VOLUME_UP));
            }
            if draw_icon_button(
                ui,
                ControlIcon::VolumeDown,
                "Volume Down",
                can_control,
                palette,
            ) {
                action = Some(UiAction::SendKey(keycode::VOLUME_DOWN));
            }

            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);

            if draw_icon_button(
                ui,
                ControlIcon::Rotate,
                "Rotate screen",
                can_control,
                palette,
            ) {
                action = Some(UiAction::RotateDevice);
            }
        });
    });

    action
}

fn draw_icon_button(
    ui: &mut egui::Ui,
    icon: ControlIcon,
    tooltip: &str,
    enabled: bool,
    palette: &AppPalette,
) -> bool {
    let desired = egui::vec2(34.0, 34.0);
    let (rect, response) = ui.allocate_exact_size(desired, egui::Sense::click());
    let visuals = ui.style().interact(&response);

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if enabled
            && (response.hovered() || response.has_focus() || response.is_pointer_button_down_on())
        {
            painter.rect_filled(rect, 8.0, palette.surface_hover);
            painter.rect_stroke(
                rect,
                8.0,
                egui::Stroke::new(BORDER_WIDTH, visuals.bg_stroke.color),
                egui::StrokeKind::Inside,
            );
        }

        let icon_color = if enabled {
            palette.icon_active
        } else {
            palette.icon_muted
        };
        let stroke = egui::Stroke::new(1.7, icon_color);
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
