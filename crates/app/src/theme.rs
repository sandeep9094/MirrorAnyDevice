use eframe::egui::{self, Color32, CornerRadius, Stroke};

/// Standard border width for flat cards, toolbars, and outlined controls.
pub const BORDER_WIDTH: f32 = 1.0;
/// Standard corner radius for cards and grouped panels.
pub const CARD_RADIUS: u8 = 12;
/// Standard corner radius for buttons and input fields.
pub const CONTROL_RADIUS: u8 = 8;

/// User-selectable appearance mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// Follow the operating system's Light / Dark preference.
    #[default]
    System,
    /// Force Light mode.
    Light,
    /// Force Dark mode.
    Dark,
}

impl ThemeMode {
    /// Cycles through `System` -> `Light` -> `Dark` -> `System`.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }

    /// Short display label used for tooltips and accessibility.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "Theme: Auto",
            Self::Light => "Theme: Light",
            Self::Dark => "Theme: Dark",
        }
    }

    /// Resolves whether dark mode should be active given the OS preference.
    #[must_use]
    pub const fn is_dark(self, system_theme: Option<egui::Theme>) -> bool {
        match self {
            Self::Light => false,
            Self::Dark => true,
            Self::System => matches!(system_theme, Some(egui::Theme::Dark)),
        }
    }
}

/// Semantic color tokens for `MirrorAnyDevice`.
///
/// New UI components should read colors from [`AppPalette`] rather than
/// constructing raw [`Color32`] values so Light and Dark modes stay consistent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppPalette {
    pub is_dark: bool,
    pub window_bg: Color32,
    pub surface: Color32,
    pub rail_bg: Color32,
    pub surface_hover: Color32,
    pub border: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub brand_blue: Color32,
    pub brand_blue_text: Color32,
    pub android_green: Color32,
    pub ready_badge_bg: Color32,
    pub ready_badge_fg: Color32,
    pub warning: Color32,
    pub warning_badge_bg: Color32,
    pub icon_active: Color32,
    pub icon_muted: Color32,
    pub error_bg: Color32,
    pub error_border: Color32,
    pub error_title: Color32,
    pub error_text: Color32,
}

impl AppPalette {
    /// Flat Light palette matching the official `MirrorAnyDevice` app icon.
    pub const LIGHT: Self = Self {
        is_dark: false,
        window_bg: Color32::from_rgb(0xF4, 0xF5, 0xF7),
        surface: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        rail_bg: Color32::from_rgb(0xF9, 0xFA, 0xFC),
        surface_hover: Color32::from_rgb(0xEC, 0xEF, 0xF4),
        border: Color32::from_rgb(0xE2, 0xE6, 0xED),
        text_primary: Color32::from_rgb(0x16, 0x18, 0x1D),
        text_secondary: Color32::from_rgb(0x5F, 0x67, 0x77),
        text_muted: Color32::from_rgb(0x8B, 0x93, 0xA7),
        brand_blue: Color32::from_rgb(0x10, 0x64, 0xEB),
        brand_blue_text: Color32::from_rgb(0x10, 0x64, 0xEB),
        android_green: Color32::from_rgb(0x3D, 0xDC, 0x84),
        ready_badge_bg: Color32::from_rgb(0xE6, 0xF9, 0xEE),
        ready_badge_fg: Color32::from_rgb(0x16, 0x65, 0x34),
        warning: Color32::from_rgb(0xD9, 0x77, 0x06),
        warning_badge_bg: Color32::from_rgb(0xFE, 0xF3, 0xC7),
        icon_active: Color32::from_rgb(0x16, 0x18, 0x1D),
        icon_muted: Color32::from_rgb(0xA8, 0xB0, 0xBE),
        error_bg: Color32::from_rgb(0xFE, 0xF2, 0xF2),
        error_border: Color32::from_rgb(0xFE, 0xCA, 0xCA),
        error_title: Color32::from_rgb(0xB9, 0x1C, 0x1C),
        error_text: Color32::from_rgb(0x7F, 0x1D, 0x1D),
    };

    /// Flat Dark studio palette for low-glare mirroring sessions.
    pub const DARK: Self = Self {
        is_dark: true,
        window_bg: Color32::from_rgb(0x11, 0x13, 0x18),
        surface: Color32::from_rgb(0x19, 0x1D, 0x24),
        rail_bg: Color32::from_rgb(0x14, 0x17, 0x1D),
        surface_hover: Color32::from_rgb(0x23, 0x28, 0x33),
        border: Color32::from_rgb(0x26, 0x2B, 0x36),
        text_primary: Color32::from_rgb(0xF4, 0xF5, 0xF7),
        text_secondary: Color32::from_rgb(0x8B, 0x93, 0xA7),
        text_muted: Color32::from_rgb(0x63, 0x6B, 0x7E),
        brand_blue: Color32::from_rgb(0x10, 0x64, 0xEB),
        brand_blue_text: Color32::from_rgb(0x4C, 0x8D, 0xF6),
        android_green: Color32::from_rgb(0x3D, 0xDC, 0x84),
        ready_badge_bg: Color32::from_rgb(0x16, 0x33, 0x26),
        ready_badge_fg: Color32::from_rgb(0x3D, 0xDC, 0x84),
        warning: Color32::from_rgb(0xF5, 0x9E, 0x0B),
        warning_badge_bg: Color32::from_rgb(0x3A, 0x28, 0x10),
        icon_active: Color32::from_rgb(0xE5, 0xE7, 0xEB),
        icon_muted: Color32::from_rgb(0x50, 0x58, 0x6B),
        error_bg: Color32::from_rgb(0x2A, 0x15, 0x17),
        error_border: Color32::from_rgb(0x5C, 0x23, 0x27),
        error_title: Color32::from_rgb(0xFC, 0xA5, 0xA5),
        error_text: Color32::from_rgb(0xFE, 0xCA, 0xCA),
    };

    /// Returns the active palette for the requested mode and current OS theme.
    #[must_use]
    pub fn resolve(mode: ThemeMode, system_theme: Option<egui::Theme>) -> &'static Self {
        if mode.is_dark(system_theme) {
            &Self::DARK
        } else {
            &Self::LIGHT
        }
    }
}

/// Applies the semantic [`AppPalette`] to `egui`'s global [`egui::Visuals`].
pub fn apply_theme(ctx: &egui::Context, palette: &AppPalette) {
    let mut visuals = if palette.is_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    visuals.window_fill = palette.window_bg;
    visuals.panel_fill = palette.window_bg;
    visuals.faint_bg_color = palette.rail_bg;
    visuals.extreme_bg_color = palette.surface;
    visuals.override_text_color = Some(palette.text_primary);
    visuals.window_stroke = Stroke::new(BORDER_WIDTH, palette.border);
    visuals.selection.bg_fill = palette.brand_blue;
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);

    let radius = CornerRadius::same(CONTROL_RADIUS);

    visuals.widgets.noninteractive.bg_fill = palette.window_bg;
    visuals.widgets.noninteractive.weak_bg_fill = palette.surface;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(BORDER_WIDTH, palette.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, palette.text_secondary);
    visuals.widgets.noninteractive.corner_radius = radius;

    visuals.widgets.inactive.bg_fill = palette.surface;
    visuals.widgets.inactive.weak_bg_fill = palette.surface;
    visuals.widgets.inactive.bg_stroke = Stroke::new(BORDER_WIDTH, palette.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, palette.text_primary);
    visuals.widgets.inactive.corner_radius = radius;

    visuals.widgets.hovered.bg_fill = palette.surface_hover;
    visuals.widgets.hovered.weak_bg_fill = palette.surface_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(BORDER_WIDTH, palette.border);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.2, palette.text_primary);
    visuals.widgets.hovered.corner_radius = radius;

    visuals.widgets.active.bg_fill = palette.surface_hover;
    visuals.widgets.active.weak_bg_fill = palette.surface_hover;
    visuals.widgets.active.bg_stroke = Stroke::new(BORDER_WIDTH, palette.brand_blue);
    visuals.widgets.active.fg_stroke = Stroke::new(1.4, palette.text_primary);
    visuals.widgets.active.corner_radius = radius;

    ctx.set_visuals(visuals);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_mode_cycles_system_light_dark() {
        assert_eq!(ThemeMode::System.next(), ThemeMode::Light);
        assert_eq!(ThemeMode::Light.next(), ThemeMode::Dark);
        assert_eq!(ThemeMode::Dark.next(), ThemeMode::System);
    }

    #[test]
    fn resolves_os_preference_only_in_system_mode() {
        assert!(ThemeMode::System.is_dark(Some(egui::Theme::Dark)));
        assert!(!ThemeMode::System.is_dark(Some(egui::Theme::Light)));
        assert!(!ThemeMode::System.is_dark(None));
        assert!(!ThemeMode::Light.is_dark(Some(egui::Theme::Dark)));
        assert!(ThemeMode::Dark.is_dark(Some(egui::Theme::Light)));
    }
}
