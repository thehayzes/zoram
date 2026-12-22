use eframe::egui::{self, Color32};

pub const USER_BUBBLE: Color32 = Color32::from_rgb(0x1f, 0x6f, 0x68);
pub const ASSISTANT_BUBBLE: Color32 = Color32::from_rgb(0x2a, 0x2f, 0x36);
pub const OK: Color32 = Color32::from_rgb(0x4a, 0xde, 0x80);
pub const WARN: Color32 = Color32::from_rgb(0xfa, 0xcc, 0x15);
pub const MUTED: Color32 = Color32::from_rgb(0x8b, 0x93, 0x9e);
pub const ERROR: Color32 = Color32::from_rgb(0xf0, 0x6a, 0x6a);

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut visuals = egui::Visuals::dark();
    visuals.window_corner_radius = egui::CornerRadius::ZERO;
    visuals.menu_corner_radius = egui::CornerRadius::ZERO;
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = egui::CornerRadius::ZERO;
    }
    ctx.set_visuals(visuals);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_theme_is_dark_with_square_controls() {
        let context = egui::Context::default();
        apply(&context);
        let visuals = context.global_style().visuals.clone();
        assert!(visuals.dark_mode);
        assert_eq!(visuals.window_corner_radius, egui::CornerRadius::ZERO);
        assert_eq!(visuals.menu_corner_radius, egui::CornerRadius::ZERO);
        for widget in [
            visuals.widgets.noninteractive,
            visuals.widgets.inactive,
            visuals.widgets.hovered,
            visuals.widgets.active,
            visuals.widgets.open,
        ] {
            assert_eq!(widget.corner_radius, egui::CornerRadius::ZERO);
        }
    }
}
