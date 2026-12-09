//! System tray icon. Zoram lives here while its window is hidden.

use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const OPEN_ID: &str = "open";
const QUIT_ID: &str = "quit";

/// Set when the user picks Quit, so the window's close handler lets the app exit.
pub static QUITTING: AtomicBool = AtomicBool::new(false);

pub fn show_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
}

/// Keeps the tray icon alive; dropping it removes the icon.
pub struct Tray {
    _icon: Option<TrayIcon>,
}

pub fn start(ctx: egui::Context) -> Tray {
    install_handlers(ctx);

    #[cfg(target_os = "linux")]
    {
        // tray-icon needs a GTK main loop, which winit does not provide.
        std::thread::spawn(move || {
            if gtk::init().is_err() {
                eprintln!("atom: could not initialise GTK; the tray icon is unavailable");
                return;
            }
            let _tray = build();
            gtk::main();
        });
        Tray { _icon: None }
    }

    #[cfg(not(target_os = "linux"))]
    {
        Tray { _icon: build() }
    }
}

fn install_handlers(ctx: egui::Context) {
    let menu_ctx = ctx.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| match event.id.as_ref() {
        OPEN_ID => show_window(&menu_ctx),
        QUIT_ID => {
            QUITTING.store(true, Ordering::SeqCst);
            menu_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        _ => {}
    }));

    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
            show_window(&ctx);
        }
    }));
}

fn build() -> Option<TrayIcon> {
    let menu = Menu::new();
    let _ = menu.append_items(&[
        &MenuItem::with_id(OPEN_ID, "Open Zoram", true, None),
        &MenuItem::with_id(QUIT_ID, "Quit", true, None),
    ]);
    TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Zoram")
        .with_icon(icon())
        .build()
        .map_err(|e| eprintln!("atom: could not create the tray icon: {e}"))
        .ok()
}

/// A filled teal circle, drawn in code until there is real artwork.
fn icon() -> Icon {
    const SIZE: u32 = 32;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    let centre = (SIZE as f32 - 1.0) / 2.0;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (dx, dy) = (x as f32 - centre, y as f32 - centre);
            let inside = dx * dx + dy * dy <= (centre - 1.0) * (centre - 1.0);
            rgba.extend_from_slice(if inside { &[0x2d, 0xd4, 0xbf, 0xff] } else { &[0, 0, 0, 0] });
        }
    }
    Icon::from_rgba(rgba, SIZE, SIZE).expect("valid icon dimensions")
}
