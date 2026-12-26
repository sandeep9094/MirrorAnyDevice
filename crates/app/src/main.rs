mod app;
mod components;
mod errors;
mod input;
mod models;
mod screens;
mod theme;

use app::MirrorApp;
use eframe::egui;

const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/icon.png");

fn load_app_icon() -> Option<egui::IconData> {
    eframe::icon_data::from_png_bytes(APP_ICON_PNG).ok()
}

fn main() -> eframe::Result {
    let icon = load_app_icon();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Mirror Any Device")
        .with_inner_size([520.0, 880.0])
        .with_min_inner_size([360.0, 480.0]);
    if let Some(window_icon) = icon.clone() {
        viewport = viewport.with_icon(window_icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Mirror Any Device",
        options,
        Box::new(move |cc| Ok(Box::new(MirrorApp::new(cc, icon)))),
    )
}
