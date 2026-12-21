use eframe::egui::{self, Color32, CornerRadius, Stroke};

pub const INK: Color32 = Color32::from_rgb(18, 18, 18);
pub const PAPER: Color32 = Color32::from_rgb(248, 248, 246);
pub const PANEL: Color32 = Color32::from_rgb(255, 255, 255);
pub const LINE: Color32 = Color32::from_rgb(218, 218, 213);
pub const USER_BUBBLE: Color32 = INK;
pub const ASSISTANT_BUBBLE: Color32 = PANEL;
pub const OK: Color32 = Color32::from_rgb(20, 126, 74);
pub const WARN: Color32 = Color32::from_rgb(173, 108, 0);
pub const MUTED: Color32 = Color32::from_rgb(105, 105, 101);
pub const ERROR: Color32 = Color32::from_rgb(190, 39, 39);

pub fn apply(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::light();
    visuals.window_corner_radius = CornerRadius::ZERO;
    visuals.menu_corner_radius = CornerRadius::ZERO;
    visuals.panel_fill = PAPER;
    visuals.window_fill = PAPER;
    visuals.extreme_bg_color = PANEL;
    visuals.faint_bg_color = Color32::from_rgb(241, 241, 238);
    visuals.override_text_color = Some(INK);
    visuals.widgets.noninteractive.bg_fill = PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    visuals.widgets.inactive.bg_fill = PANEL;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, INK);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(238, 238, 234);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, INK);
    visuals.widgets.active.bg_fill = INK;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, INK);
    visuals.selection.bg_fill = INK;
    visuals.selection.stroke = Stroke::new(1.0, INK);
    ctx.set_visuals(visuals);

    ctx.style_mut_of(egui::Theme::Light, |style| {
        style.visuals.window_corner_radius = CornerRadius::ZERO;
        style.visuals.menu_corner_radius = CornerRadius::ZERO;
        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        style.spacing.window_margin = egui::Margin::same(12);
        style.spacing.button_padding = egui::vec2(14.0, 8.0);
        style.spacing.indent = 16.0;
        style.visuals.widgets.noninteractive.corner_radius = CornerRadius::ZERO;
        style.visuals.widgets.inactive.corner_radius = CornerRadius::ZERO;
        style.visuals.widgets.hovered.corner_radius = CornerRadius::ZERO;
        style.visuals.widgets.active.corner_radius = CornerRadius::ZERO;
        style.visuals.widgets.open.corner_radius = CornerRadius::ZERO;
    });
}
