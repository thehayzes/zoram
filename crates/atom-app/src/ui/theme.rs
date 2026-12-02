use eframe::egui::{self, Color32};

pub const USER_BUBBLE: Color32 = Color32::from_rgb(0x1f, 0x6f, 0x68);
pub const ASSISTANT_BUBBLE: Color32 = Color32::from_rgb(0x2a, 0x2f, 0x36);
pub const ERROR: Color32 = Color32::from_rgb(0xf0, 0x6a, 0x6a);

pub fn apply(ctx: &egui::Context) {
    ctx.set_visuals(egui::Visuals::dark());
}
