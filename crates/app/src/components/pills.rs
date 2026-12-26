use eframe::egui;

use crate::components::TOP_BAR_H;
use crate::theme::{AppPalette, BORDER_WIDTH, CONTROL_RADIUS, ThemeMode};

/// Draws the outlined Refresh button with a painted circular arrow icon.
#[must_use]
pub fn draw_refresh_button(ui: &mut egui::Ui, palette: &AppPalette) -> bool {
    let desired = egui::vec2(78.0, TOP_BAR_H);
    let (rect, response) = ui.allocate_exact_size(desired, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if response.hovered() {
            palette.surface_hover
        } else {
            palette.surface
        };
        let painter = ui.painter();
        painter.rect_filled(rect, f32::from(CONTROL_RADIUS), fill);
        painter.rect_stroke(
            rect,
            f32::from(CONTROL_RADIUS),
            egui::Stroke::new(BORDER_WIDTH, palette.border),
            egui::StrokeKind::Inside,
        );
        let c = egui::pos2(rect.left() + 14.0, rect.center().y);
        let stroke = egui::Stroke::new(1.5, palette.text_primary);
        let pts: Vec<egui::Pos2> = (0..=14_u16)
            .map(|i| {
                let t = f32::from(i) / 14.0;
                let a = -0.35 + t * (std::f32::consts::TAU * 0.78);
                egui::pos2(c.x + 5.0 * a.cos(), c.y + 5.0 * a.sin())
            })
            .collect();
        if let Some(&tip) = pts.last() {
            painter.add(egui::Shape::line(pts, stroke));
            painter.line_segment([tip, egui::pos2(tip.x - 3.2, tip.y - 0.5)], stroke);
            painter.line_segment([tip, egui::pos2(tip.x + 0.5, tip.y - 3.2)], stroke);
        }
        painter.text(
            egui::pos2(rect.left() + 26.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            "Refresh",
            egui::FontId::proportional(12.0),
            palette.text_primary,
        );
    }
    response.clicked()
}

/// Draws the pill-shaped theme mode button (`Auto` / `Light` / `Dark`) with matching icon.
#[must_use]
pub fn draw_theme_pill_button(ui: &mut egui::Ui, mode: ThemeMode, palette: &AppPalette) -> bool {
    let label = match mode {
        ThemeMode::System => "Auto",
        ThemeMode::Light => "Light",
        ThemeMode::Dark => "Dark",
    };
    let desired = egui::vec2(66.0, TOP_BAR_H);
    let (rect, response) = ui.allocate_exact_size(desired, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if response.hovered() {
            palette.surface_hover
        } else {
            palette.surface
        };
        let painter = ui.painter();
        painter.rect_filled(rect, 14.0, fill);
        painter.rect_stroke(
            rect,
            14.0,
            egui::Stroke::new(BORDER_WIDTH, palette.border),
            egui::StrokeKind::Inside,
        );
        let c = egui::pos2(rect.left() + 15.0, rect.center().y);
        let r = 5.5;
        let stroke = egui::Stroke::new(1.4, palette.text_primary);
        match mode {
            ThemeMode::System => {
                painter.circle_stroke(c, r, stroke);
                let mut left_semi = Vec::with_capacity(11);
                for i in 0..=10_u16 {
                    let t = f32::from(i) / 10.0;
                    let a = std::f32::consts::FRAC_PI_2 + t * std::f32::consts::PI;
                    left_semi.push(egui::pos2(c.x + r * a.cos(), c.y + r * a.sin()));
                }
                painter.add(egui::Shape::convex_polygon(
                    left_semi,
                    palette.text_primary,
                    egui::Stroke::NONE,
                ));
            }
            ThemeMode::Light => {
                painter.circle_stroke(c, 3.2, stroke);
                for i in 0..8_u16 {
                    let a = f32::from(i) * std::f32::consts::FRAC_PI_4;
                    let dir = egui::vec2(a.cos(), a.sin());
                    painter.line_segment([c + dir * 4.8, c + dir * 6.5], stroke);
                }
            }
            ThemeMode::Dark => {
                painter.circle_filled(c, r, palette.text_primary);
                painter.circle_filled(egui::pos2(c.x + 2.6, c.y - 2.0), r * 0.85, fill);
            }
        }
        painter.text(
            egui::pos2(rect.left() + 27.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(12.0),
            palette.text_primary,
        );
    }
    response
        .on_hover_text(format!("{} (click to switch)", mode.label()))
        .clicked()
}

/// Draws the pill-shaped Audio toggle with a two-state speaker icon and sliding switch.
#[must_use]
pub fn draw_audio_switch_pill(
    ui: &mut egui::Ui,
    on: bool,
    enabled: bool,
    palette: &AppPalette,
    tooltip: &str,
) -> bool {
    let desired = egui::vec2(98.0, TOP_BAR_H);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(desired, sense);
    if ui.is_rect_visible(rect) {
        let fg = if enabled {
            palette.text_primary
        } else {
            palette.text_muted
        };
        let fill = if enabled && response.hovered() {
            palette.surface_hover
        } else {
            palette.surface
        };
        let painter = ui.painter();
        painter.rect_filled(rect, 14.0, fill);
        painter.rect_stroke(
            rect,
            14.0,
            egui::Stroke::new(BORDER_WIDTH, palette.border),
            egui::StrokeKind::Inside,
        );

        let c = egui::pos2(rect.left() + 15.0, rect.center().y);
        let stroke = egui::Stroke::new(1.4, fg);
        let speaker = [
            egui::pos2(c.x - 4.8, c.y - 2.0),
            egui::pos2(c.x - 2.4, c.y - 2.0),
            egui::pos2(c.x + 0.4, c.y - 4.8),
            egui::pos2(c.x + 0.4, c.y + 4.8),
            egui::pos2(c.x - 2.4, c.y + 2.0),
            egui::pos2(c.x - 4.8, c.y + 2.0),
        ];
        painter.add(egui::Shape::closed_line(speaker.to_vec(), stroke));
        if on {
            let pts: Vec<egui::Pos2> = (0..=6_u16)
                .map(|i| {
                    let t = f32::from(i) / 6.0;
                    let a = -0.75 + t * 1.5;
                    egui::pos2(c.x + 1.0 + 3.8 * a.cos(), c.y + 3.8 * a.sin())
                })
                .collect();
            painter.add(egui::Shape::line(pts, stroke));
        } else {
            painter.line_segment(
                [
                    egui::pos2(c.x + 2.2, c.y - 2.6),
                    egui::pos2(c.x + 5.6, c.y + 2.6),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(c.x + 5.6, c.y - 2.6),
                    egui::pos2(c.x + 2.2, c.y + 2.6),
                ],
                stroke,
            );
        }

        painter.text(
            egui::pos2(rect.left() + 26.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            "Audio",
            egui::FontId::proportional(12.0),
            fg,
        );

        let sw_rect = egui::Rect::from_center_size(
            egui::pos2(rect.right() - 19.0, rect.center().y),
            egui::vec2(26.0, 15.0),
        );
        let track_color = if on {
            if enabled {
                palette.brand_blue
            } else {
                palette.brand_blue.linear_multiply(0.55)
            }
        } else {
            palette.border
        };
        painter.rect_filled(sw_rect, 7.5, track_color);
        let thumb_x = if on {
            sw_rect.right() - 7.5
        } else {
            sw_rect.left() + 7.5
        };
        painter.circle_filled(
            egui::pos2(thumb_x, sw_rect.center().y),
            5.5,
            egui::Color32::WHITE,
        );
    }
    response.on_hover_text(tooltip).clicked() && enabled
}
