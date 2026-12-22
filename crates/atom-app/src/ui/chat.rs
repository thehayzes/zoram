use super::{theme, AtomApp};
use atom_core::{Command, Role};
use eframe::egui;

pub fn show(ui: &mut egui::Ui, app: &mut AtomApp) {
    egui::Panel::bottom("input").show(ui, |ui| {
        ui.add_space(6.0);
        if let Some((id, prompt)) = app.approval.clone() {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.colored_label(theme::WARN, "Zoram wants to:");
                egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(prompt).monospace()).wrap().selectable(true));
                });
                ui.horizontal(|ui| {
                    if ui.button("Allow").clicked() {
                        app.approval = None;
                        app.agent.send(Command::Approve { id, allowed: true });
                    }
                    if ui.button("Deny").clicked() {
                        app.approval = None;
                        app.agent.send(Command::Approve { id, allowed: false });
                    }
                });
            });
        }
        if let Some(error) = &app.error {
            ui.colored_label(theme::ERROR, error);
        }
        egui::Frame::new().fill(theme::INK).inner_margin(8.0).show(ui, |ui| ui.horizontal(|ui| {
            let editor = egui::TextEdit::multiline(&mut app.input)
                .hint_text(egui::RichText::new("Message Zoram (Enter to send, Shift+Enter for a new line)").color(egui::Color32::LIGHT_GRAY))
                .text_color(egui::Color32::WHITE)
                .frame(egui::Frame::new())
                .desired_rows(2)
                .desired_width((ui.available_width() - 80.0).max(0.0));
            let response = ui.add(editor);

            let enter_pressed = response.has_focus()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            if enter_pressed {
                app.submit();
                response.request_focus();
            }

            ui.vertical(|ui| {
                if app.busy {
                    if ui.add(egui::Button::new(egui::RichText::new("Stop").color(egui::Color32::WHITE)).fill(theme::INK)).clicked() {
                        app.agent.send(Command::Cancel);
                    }
                } else if ui.add(egui::Button::new(egui::RichText::new("Send").color(egui::Color32::WHITE)).fill(theme::INK)).clicked() {
                    app.submit();
                }
                if ui.add(egui::Button::new(egui::RichText::new("Clear").color(egui::Color32::WHITE)).fill(theme::INK)).clicked() {
                    app.agent.send(Command::Clear);
                }
            });
        }));
        ui.add_space(6.0);
    });

    egui::CentralPanel::default().show(ui, |ui| {
        egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink(false).show(ui, |ui| {
            for message in &app.messages {
                bubble(ui, message.role, &message.text);
            }
            if app.busy && app.messages.last().is_none_or(|m| m.role != Role::Assistant) {
                let step = (ui.input(|input| input.time) * 3.0) as usize % 3 + 1;
                ui.weak(format!("Thinking{}", ".".repeat(step)));
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(330));
            }
        });
    });
}

fn bubble(ui: &mut egui::Ui, role: Role, text: &str) {
    if role == Role::Tool {
        ui.weak(text);
        return;
    }
    let (fill, text_color, layout) = match role {
        Role::User => (theme::USER_BUBBLE, egui::Color32::WHITE, egui::Layout::right_to_left(egui::Align::TOP)),
        _ => (theme::ASSISTANT_BUBBLE, theme::INK, egui::Layout::left_to_right(egui::Align::TOP)),
    };
    ui.with_layout(layout, |ui| {
        egui::Frame::new().fill(fill).inner_margin(8.0).show(ui, |ui| {
            ui.set_width((ui.available_width() * 0.85 - 16.0).max(0.0));
            ui.add(egui::Label::new(egui::RichText::new(text).color(text_color)).wrap().selectable(true));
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
