use eframe::egui::{self, Color32};

pub const INK: Color32 = Color32::from_rgb(0x1b, 0x26, 0x2a);
pub const USER_BUBBLE: Color32 = INK;
pub const ASSISTANT_BUBBLE: Color32 = Color32::from_rgb(0xf4, 0xf6, 0xf6);
pub const OK: Color32 = Color32::from_rgb(0x18, 0x72, 0x51);
pub const WARN: Color32 = Color32::from_rgb(0x89, 0x55, 0x09);
pub const MUTED: Color32 = Color32::from_rgb(0x5d, 0x6a, 0x6e);
pub const ERROR: Color32 = Color32::from_rgb(0xb1, 0x28, 0x28);

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Light);
    let mut visuals = egui::Visuals::light();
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
    fn default_theme_is_light_with_square_controls() {
        let context = egui::Context::default();
        apply(&context);
        let visuals = context.global_style().visuals.clone();
        assert!(!visuals.dark_mode);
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
