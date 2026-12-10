//! Keeps Zoram to one running instance (and so one tray icon). A second launch
//! asks the first to show its window and exits.

use eframe::egui;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::OnceLock;
use std::time::Duration;

const PORT: u16 = 47_913;
const MAGIC: &[u8] = b"zoram-show\n";

static CONTEXT: OnceLock<egui::Context> = OnceLock::new();

/// Called once the window exists, so later launches can raise it.
pub fn set_context(ctx: egui::Context) {
    let _ = CONTEXT.set(ctx);
}

/// Returns the guard to keep for the process lifetime, or `None` when another
/// Zoram is already running and has been told to show itself.
pub fn acquire() -> Option<Guard> {
    match TcpListener::bind((Ipv4Addr::LOCALHOST, PORT)) {
        Ok(listener) => {
            std::thread::spawn(move || serve(listener));
            Some(Guard)
        }
        Err(_) => match notify_running() {
            true => None,
            // Something else owns the port; run normally rather than refuse to start.
            false => Some(Guard),
        },
    }
}

pub struct Guard;

fn notify_running() -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, PORT).into(), Duration::from_secs(2)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    if stream.write_all(MAGIC).is_err() {
        return false;
    }
    let mut reply = [0u8; 2];
    stream.read_exact(&mut reply).is_ok() && &reply == b"ok"
}

fn serve(listener: TcpListener) {
    for mut stream in listener.incoming().flatten() {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut buffer = [0u8; 11];
        if stream.read_exact(&mut buffer).is_ok() && buffer == MAGIC {
            if let Some(ctx) = CONTEXT.get() {
                crate::tray::show_window(ctx);
            }
            let _ = stream.write_all(b"ok");
        }
    }
}
