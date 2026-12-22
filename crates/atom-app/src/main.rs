// Release builds on Windows must not open a console window.
#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

mod single;
mod tray;
mod ui;

use atom_core::Config;
use eframe::egui;

fn main() -> eframe::Result {
    // Another Zoram is running: it was asked to show its window, so exit quietly.
    let Some(_instance) = single::acquire() else { return Ok(()) };
    let config = Config::load().unwrap_or_else(|error| {
        eprintln!("atom: {error:#}; using default settings");
        Config::default()
    });
    let (integrations, integration_load_error) = match atom_core::integrations::load() {
        Ok(integrations) => (integrations, None),
        Err(error) => (Vec::new(), Some(format!("Could not load integrations: {error:#}"))),
    };
    // Zoram normally starts hidden in the tray; `--show` opens the window immediately.
    let show = integration_load_error.is_some() || std::env::args().any(|arg| arg == "--show");

    let viewport = egui::ViewportBuilder::default()
        .with_title("Zoram")
        .with_inner_size([480.0, 640.0])
        .with_min_inner_size([320.0, 400.0])
        .with_visible(show)
        .with_taskbar(false);

    eframe::run_native(
        "Zoram",
        eframe::NativeOptions { viewport, ..Default::default() },
        Box::new(move |cc| Ok(Box::new(ui::AtomApp::new(cc, config, integrations, integration_load_error)))),
    )
}
