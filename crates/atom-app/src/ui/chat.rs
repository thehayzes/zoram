use super::{theme, AtomApp};
use atom_core::{Command, Role};
use eframe::egui;

pub fn show(ui: &mut egui::Ui, app: &mut AtomApp) {
    egui::Panel::bottom("input").show(ui, |ui| {
        ui.set_min_height(92.0);
        egui::Frame::new()
            .fill(theme::PAPER)
            .inner_margin(egui::Margin::symmetric(18, 12))
            .show(ui, |ui| {
        if let Some(prompt) = app.approval.clone() {
            egui::Frame::new()
                .fill(theme::PANEL)
                .stroke(egui::Stroke::new(1.0, theme::INK))
                .corner_radius(0.0)
                .inner_margin(10)
                .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.colored_label(theme::WARN, "Zoram wants to:");
                egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(prompt).monospace()).wrap().selectable(true));
                });
                ui.horizontal(|ui| {
                    if ui.button("Allow").clicked() {
                        app.approval = None;
                        app.agent.send(Command::Approve(true));
                    }
                    if ui.button("Deny").clicked() {
                        app.approval = None;
                        app.agent.send(Command::Approve(false));
                    }
                });
            });
        }
        if let Some(error) = &app.error {
            ui.colored_label(theme::ERROR, error);
        }
        ui.horizontal(|ui| {
            egui::Frame::new()
                .fill(theme::INK)
                .corner_radius(0.0)
                .inner_margin(egui::Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_min_width((ui.available_width() - 92.0).max(180.0));
                    let editor = egui::TextEdit::multiline(&mut app.input)
                        .hint_text("Message Zoram")
                        .text_color(theme::PANEL)
                        .frame(egui::Frame::NONE)
                        .desired_rows(2)
                        .desired_width(ui.available_width());
                    let response = ui.add(editor);

                    let enter_pressed = response.has_focus()
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                    if enter_pressed {
                        app.submit();
                        response.request_focus();
                    }

                    ui.vertical(|ui| {
                        if app.busy {
                            if ui.button("Stop").clicked() {
                                app.agent.send(Command::Cancel);
                            }
                        } else if ui.button("Send").clicked() {
                            app.submit();
                        }
                        if ui.button("Clear").clicked() {
                            app.agent.send(Command::Clear);
                        }
                    });
                });
        });
            });
    });

    egui::CentralPanel::default().show(ui, |ui| {
        egui::Frame::new().fill(theme::PAPER).show(ui, |ui| {
            egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink(false).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                if app.messages.is_empty() {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| {
                        ui.heading("What can I do for you?");
                        ui.weak("Ask, create, analyze, or connect a service.");
                    });
                }
                for message in &app.messages {
                    bubble(ui, message.role, &message.text);
                }
                if app.busy && app.messages.last().is_none_or(|m| m.role != Role::Assistant) {
                    thinking(ui);
                }
            });
        });
    });
}

fn thinking(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.weak("Zoram is thinking");
        let t = ui.ctx().input(|i| i.time) as f32;
        for i in 0..3 {
            let alpha = ((t * 3.0 - i as f32 * 0.22).sin() * 0.5 + 0.5).clamp(0.15, 1.0);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(5.0, 5.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 0.0, theme::INK.gamma_multiply(alpha));
        }
        ui.ctx().request_repaint();
    });
}

fn bubble(ui: &mut egui::Ui, role: Role, text: &str) {
    if role == Role::Tool {
        ui.weak(text);
        return;
    }
    let (fill, text_color, layout) = match role {
        Role::User => (theme::USER_BUBBLE, theme::PANEL, egui::Layout::right_to_left(egui::Align::TOP)),
        _ => (theme::ASSISTANT_BUBBLE, theme::INK, egui::Layout::left_to_right(egui::Align::TOP)),
    };
    ui.add_space(6.0);
    ui.with_layout(layout, |ui| {
        egui::Frame::new()
            .fill(fill)
            .stroke(egui::Stroke::new(1.0, theme::INK))
            .corner_radius(0.0)
            .inner_margin(egui::Margin::symmetric(14, 11))
            .show(ui, |ui| {
                ui.set_max_width((ui.available_width() * 0.72).clamp(220.0, 720.0));
                ui.add(egui::Label::new(
                    egui::RichText::new(text).color(text_color),
                ).wrap());
            });
    });
    ui.add_space(4.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_messages_fit_a_narrow_window() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 600.0))),
            ..Default::default()
        };
        let mut width = 0.0;
        let mut height = 0.0;
        let mut output = ctx.run_ui(input, |ui| {
            let before = ui.cursor().top();
            bubble(ui, Role::Assistant, &"averylongword".repeat(100));
            width = ui.min_rect().width();
            height = ui.cursor().top() - before;
        });
        output.textures_delta.clear();
        assert!(width <= 320.0, "message overflowed: {width}");
        assert!(height > 40.0, "message did not wrap: {height}");
    }
}
