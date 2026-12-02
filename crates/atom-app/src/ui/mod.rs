//! Window UI. Everything visual lives in this module so it can be reworked
//! without touching the tray or the core.

mod chat;
mod theme;

use crate::tray::{self, Tray};
use atom_core::{AgentHandle, Command, Config, Event, Role};
use eframe::egui;
use std::sync::atomic::Ordering;

pub struct ChatMessage {
    pub role: Role,
    pub text: String,
}

pub struct AtomApp {
    agent: AgentHandle,
    _tray: Tray,
    messages: Vec<ChatMessage>,
    input: String,
    busy: bool,
    error: Option<String>,
}

impl AtomApp {
    pub fn new(cc: &eframe::CreationContext<'_>, config: Config) -> Self {
        theme::apply(&cc.egui_ctx);

        let ctx = cc.egui_ctx.clone();
        let agent = atom_core::spawn(config, {
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        });

        Self {
            agent,
            _tray: tray::start(ctx),
            messages: Vec::new(),
            input: String::new(),
            busy: false,
            error: None,
        }
    }

    fn drain_events(&mut self) {
        while let Some(event) = self.agent.try_recv() {
            match event {
                Event::Delta(delta) => match self.messages.last_mut() {
                    Some(last) if last.role == Role::Assistant && self.busy => last.text.push_str(&delta),
                    _ => self.messages.push(ChatMessage { role: Role::Assistant, text: delta }),
                },
                Event::Done => self.busy = false,
                Event::Error(message) => {
                    self.busy = false;
                    self.error = Some(message);
                }
                Event::Cleared => {
                    self.messages.clear();
                    self.busy = false;
                    self.error = None;
                }
            }
        }
    }

    fn submit(&mut self) {
        let text = self.input.trim().to_owned();
        if text.is_empty() || self.busy {
            return;
        }
        self.input.clear();
        self.error = None;
        self.busy = true;
        self.messages.push(ChatMessage { role: Role::User, text: text.clone() });
        self.agent.send(Command::Send(text));
    }

    /// Closing the window hides it; only the tray's Quit exits.
    fn handle_close(&self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !tray::QUITTING.load(Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
    }
}

impl eframe::App for AtomApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_close(&ctx);
        self.drain_events();
        chat::show(ui, self);
    }
}
