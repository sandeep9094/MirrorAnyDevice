use eframe::egui;
use mirror_core::protocol::{
    BUTTON_PRIMARY, ControlMessage, KeyAction, POINTER_ID_GENERIC_FINGER, TouchAction, keycode,
};
use mirror_core::server::MirrorSession;

/// Fits an image of `image_size` inside `available` while preserving aspect ratio.
#[must_use]
pub fn fit_aspect(available: egui::Vec2, image_size: [usize; 2]) -> egui::Vec2 {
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

/// Maps a pointer position inside `image_rect` to device pixel coordinates.
#[must_use]
pub fn map_point_to_device(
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

/// Maps an `egui` key to its corresponding Android keycode.
#[must_use]
pub fn map_egui_key(key: egui::Key) -> Option<u32> {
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

/// Converts `egui` modifier flags to Android `META_*` bit flags.
#[must_use]
pub fn map_modifiers(modifiers: egui::Modifiers) -> u32 {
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

/// Forwards pointer down/move/up and scroll wheel input over the active mirroring session.
pub fn handle_pointer_and_scroll(
    ui: &egui::Ui,
    response: &egui::Response,
    image_rect: egui::Rect,
    screen_dims: (u16, u16),
    session: &MirrorSession,
    pointer_down: &mut bool,
) {
    let (screen_width, screen_height) = screen_dims;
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
        *pointer_down = true;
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
    } else if *pointer_down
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

    if *pointer_down && (primary_released || !primary_down) {
        *pointer_down = false;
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

/// Forwards text and navigation key events to the active mirroring session.
pub fn handle_keyboard(ctx: &egui::Context, session: &MirrorSession) {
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

#[cfg(test)]
mod tests {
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
