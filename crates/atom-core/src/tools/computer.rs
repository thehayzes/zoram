//! Lets the model use this computer: run commands, look at the screen, and
//! drive the mouse and keyboard.

use super::{Output, ToolDef};
use base64::Engine as _;
use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use image::{imageops, DynamicImage, ImageFormat, RgbaImage};
use serde_json::{json, Map, Value};
use std::io::Cursor;
use std::sync::Mutex;
use std::time::Duration;

type Args = Map<String, Value>;

/// Screenshots are shrunk so their longest side is at most this many pixels.
const MAX_IMAGE_EDGE: u32 = 1280;
const DEFAULT_COMMAND_SECS: u64 = 30;
const MAX_COMMAND_SECS: u64 = 600;
/// Pause between synthetic input events so applications can keep up.
const INPUT_PAUSE: Duration = Duration::from_millis(60);

/// Longest a call may take, for the caller's timeout.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(MAX_COMMAND_SECS + 30);

/// How screenshot pixels map onto the real screen.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    scale_x: f64,
    scale_y: f64,
    left: i32,
    top: i32,
}

impl View {
    fn to_screen(self, x: i64, y: i64) -> (i32, i32) {
        let map = |v: i64, scale: f64, origin: i32| (v as f64 * scale).round() as i32 + origin;
        (map(x, self.scale_x, self.left), map(y, self.scale_y, self.top))
    }
}

#[derive(Default)]
pub struct Computer {
    /// Set by the latest screenshot; mouse coordinates are relative to it.
    view: Mutex<Option<View>>,
}

impl Computer {
    pub fn tools() -> Vec<ToolDef> {
        let point = |what: &str| {
            json!({ "type": "integer", "description": format!("{what} in screenshot pixels, from the top-left corner") })
        };
        vec![
            ToolDef {
                name: "screenshot".into(),
                description: "Take a screenshot of the screen so you can see it. Always do this before using the mouse; coordinates refer to the most recent screenshot.".into(),
                schema: json!({ "type": "object", "properties": {} }),
            },
            ToolDef {
                name: "run_command".into(),
                description: format!(
                    "Run a shell command on this computer ({}) and return its exit code and output.",
                    if cfg!(windows) { "Windows cmd.exe" } else { "sh" }
                ),
                schema: json!({
                    "type": "object",
                    "properties": {
                        "command": { "type": "string" },
                        "timeout_secs": { "type": "integer", "description": "Seconds before the command is killed (default 30, max 600)" }
                    },
                    "required": ["command"]
                }),
            },
            ToolDef {
                name: "mouse_move".into(),
                description: "Move the mouse pointer. Take a screenshot first.".into(),
                schema: json!({
                    "type": "object",
                    "properties": { "x": point("X position"), "y": point("Y position") },
                    "required": ["x", "y"]
                }),
            },
            ToolDef {
                name: "click".into(),
                description: "Click a mouse button, optionally after moving to x,y. Without x and y it clicks where the pointer already is.".into(),
                schema: json!({
                    "type": "object",
                    "properties": {
                        "x": point("X position"),
                        "y": point("Y position"),
                        "button": { "type": "string", "enum": ["left", "right", "middle"] },
                        "double": { "type": "boolean", "description": "Double-click" }
                    }
                }),
            },
            ToolDef {
                name: "type_text".into(),
                description: "Type text with the keyboard into the focused window.".into(),
                schema: json!({
                    "type": "object",
                    "properties": { "text": { "type": "string" } },
                    "required": ["text"]
                }),
            },
            ToolDef {
                name: "key_press".into(),
                description: "Press a key or shortcut, e.g. `enter`, `escape`, `ctrl+c`, `alt+tab`, `ctrl+shift+t`, `f5`, `win`.".into(),
                schema: json!({
                    "type": "object",
                    "properties": { "keys": { "type": "string" } },
                    "required": ["keys"]
                }),
            },
            ToolDef {
                name: "scroll".into(),
                description: "Scroll the mouse wheel vertically at the pointer. Positive scrolls down, negative scrolls up.".into(),
                schema: json!({
                    "type": "object",
                    "properties": { "amount": { "type": "integer", "description": "Number of wheel clicks" } },
                    "required": ["amount"]
                }),
            },
        ]
    }

    /// Everything except looking at the screen changes something.
    pub fn needs_approval(tool: &str) -> bool {
        tool != "screenshot"
    }

    /// A short human-readable description of an action, for the approval prompt.
    pub fn describe(tool: &str, args: &Value) -> String {
        let text = |key: &str| args[key].as_str().unwrap_or("").to_owned();
        let number = |key: &str| args[key].as_i64();
        match tool {
            "run_command" => format!("Run this command:\n{}", text("command")),
            "type_text" => format!("Type this text:\n{}", text("text")),
            "key_press" => format!("Press: {}", text("keys")),
            "mouse_move" => format!("Move the mouse to ({}, {})", number("x").unwrap_or(0), number("y").unwrap_or(0)),
            "click" => {
                let kind = if args["double"].as_bool() == Some(true) { "Double-click" } else { "Click" };
                let button = args["button"].as_str().unwrap_or("left");
                match (number("x"), number("y")) {
                    (Some(x), Some(y)) => format!("{kind} the {button} button at ({x}, {y})"),
                    _ => format!("{kind} the {button} button at the current pointer position"),
                }
            }
            "scroll" => format!("Scroll the mouse wheel by {}", number("amount").unwrap_or(0)),
            other => format!("Run {other}"),
        }
    }

    pub async fn call(&self, tool: &str, args: Args) -> Result<Output, String> {
        match tool {
            "screenshot" => self.screenshot().await,
            "run_command" => run_command(&args).await.map(Output::text),
            "mouse_move" => {
                let (x, y) = self.target(&args)?.ok_or("`x` and `y` are required")?;
                input(move |e| e.move_mouse(x, y, Coordinate::Abs).map_err(err)).await?;
                Ok(Output::text(format!("Moved the pointer to ({x}, {y}) on screen")))
            }
            "click" => {
                let target = self.target(&args)?;
                let button = match args.get("button").and_then(Value::as_str).unwrap_or("left") {
                    "left" => Button::Left,
                    "right" => Button::Right,
                    "middle" => Button::Middle,
                    other => return Err(format!("unknown button `{other}`")),
                };
                let clicks = if args.get("double").and_then(Value::as_bool) == Some(true) { 2 } else { 1 };
                input(move |e| {
                    if let Some((x, y)) = target {
                        e.move_mouse(x, y, Coordinate::Abs).map_err(err)?;
                        std::thread::sleep(INPUT_PAUSE);
                    }
                    for _ in 0..clicks {
                        e.button(button, Direction::Click).map_err(err)?;
                        std::thread::sleep(INPUT_PAUSE);
                    }
                    Ok(())
                })
                .await?;
                Ok(Output::text("Clicked"))
            }
            "type_text" => {
                let text = string(&args, "text")?;
                let count = text.chars().count();
                input(move |e| e.text(&text).map_err(err)).await?;
                Ok(Output::text(format!("Typed {count} characters")))
            }
            "key_press" => {
                let keys = string(&args, "keys")?;
                let (modifiers, key) = parse_keys(&keys)?;
                input(move |e| press(e, &modifiers, key)).await?;
                Ok(Output::text(format!("Pressed {keys}")))
            }
            "scroll" => {
                let amount = args.get("amount").and_then(Value::as_i64).ok_or("`amount` is required")?;
                let amount = i32::try_from(amount.clamp(-100, 100)).unwrap_or(0);
                input(move |e| e.scroll(amount, Axis::Vertical).map_err(err)).await?;
                Ok(Output::text(format!("Scrolled {amount}")))
            }
            other => Err(format!("unknown computer tool `{other}`")),
        }
    }

    /// Converts optional `x`/`y` screenshot coordinates to screen coordinates.
    fn target(&self, args: &Args) -> Result<Option<(i32, i32)>, String> {
        let (Some(x), Some(y)) = (args.get("x").and_then(Value::as_i64), args.get("y").and_then(Value::as_i64)) else {
            return Ok(None);
        };
        let view = (*self.view.lock().unwrap()).ok_or("Take a screenshot first so the coordinates are known")?;
        Ok(Some(view.to_screen(x, y)))
    }

    async fn screenshot(&self) -> Result<Output, String> {
        let frame = tokio::task::spawn_blocking(capture).await.map_err(|e| e.to_string())??;
        let (width, height) = frame.image.dimensions();
        let (out_w, out_h) = fit(width, height);
        let image = if (out_w, out_h) == (width, height) {
            frame.image
        } else {
            imageops::resize(&frame.image, out_w, out_h, imageops::FilterType::Triangle)
        };

        let mut png = Vec::new();
        DynamicImage::ImageRgba8(image)
            .to_rgb8()
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .map_err(|e| format!("could not encode the screenshot: {e}"))?;

        *self.view.lock().unwrap() =
            Some(View {
                scale_x: f64::from(frame.screen_width) / f64::from(out_w),
                scale_y: f64::from(frame.screen_height) / f64::from(out_h),
                left: frame.left, top: frame.top,
            });
        Ok(Output {
            text: format!("Screenshot attached ({out_w}x{out_h} pixels). Use coordinates from this image for the mouse."),
            images: vec![base64::engine::general_purpose::STANDARD.encode(png)],
        })
    }
}

/// Size to scale a width×height screenshot down to, keeping the aspect ratio.
fn fit(width: u32, height: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= MAX_IMAGE_EDGE {
        return (width, height);
    }
    let scale = f64::from(MAX_IMAGE_EDGE) / f64::from(longest);
    let shrink = |v: u32| ((f64::from(v) * scale).round() as u32).max(1);
    (shrink(width), shrink(height))
}

fn string(args: &Args, key: &str) -> Result<String, String> {
    args.get(key).and_then(Value::as_str).map(str::to_owned).ok_or_else(|| format!("`{key}` is required"))
}

fn err(error: impl std::fmt::Display) -> String {
    format!("input failed: {error}")
}

/// Runs blocking keyboard/mouse work off the async threads with a fresh `Enigo`.
async fn input<R: Send + 'static>(
    work: impl FnOnce(&mut Enigo) -> Result<R, String> + Send + 'static,
) -> Result<R, String> {
    tokio::task::spawn_blocking(move || {
        let mut enigo = Enigo::new(&Settings::default())
            .map_err(|e| format!("could not control the keyboard and mouse: {e}"))?;
        work(&mut enigo)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn press(enigo: &mut Enigo, modifiers: &[Key], key: Key) -> Result<(), String> {
    let mut held = Vec::new();
    let mut result = Ok(());
    for &modifier in modifiers {
        match enigo.key(modifier, Direction::Press) {
            Ok(()) => held.push(modifier),
            Err(e) => {
                result = Err(err(e));
                break;
            }
        }
    }
    if result.is_ok() {
        result = enigo.key(key, Direction::Click).map_err(err);
    }
    // Never leave a modifier stuck down.
    for modifier in held.into_iter().rev() {
        let _ = enigo.key(modifier, Direction::Release);
    }
    result
}

/// Splits `ctrl+shift+t` into its modifiers and the final key.
fn parse_keys(keys: &str) -> Result<(Vec<Key>, Key), String> {
    let mut parts: Vec<&str> = keys.split('+').map(str::trim).collect();
    // A lone "+" (or "ctrl++") means the plus key itself.
    if keys.trim() == "+" {
        parts = vec!["+"];
    } else if keys.trim_end().ends_with("++") {
        parts.pop();
        parts.pop();
        parts.push("+");
    }
    let Some((last, modifiers)) = parts.split_last().filter(|(last, _)| !last.is_empty()) else {
        return Err("`keys` must name a key".into());
    };
    let modifiers = modifiers
        .iter()
        .map(|m| match m.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => Ok(Key::Control),
            "shift" => Ok(Key::Shift),
            "alt" | "option" => Ok(Key::Alt),
            "win" | "windows" | "super" | "meta" | "cmd" | "command" => Ok(Key::Meta),
            other => Err(format!("unknown modifier `{other}`")),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((modifiers, parse_key(last)?))
}

fn parse_key(name: &str) -> Result<Key, String> {
    let lower = name.to_ascii_lowercase();
    let key = match lower.as_str() {
        "enter" | "return" => Key::Return,
        "tab" => Key::Tab,
        "esc" | "escape" => Key::Escape,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "space" => Key::Space,
        "up" => Key::UpArrow,
        "down" => Key::DownArrow,
        "left" => Key::LeftArrow,
        "right" => Key::RightArrow,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "win" | "windows" | "super" | "meta" | "cmd" | "command" => Key::Meta,
        "ctrl" | "control" => Key::Control,
        "shift" => Key::Shift,
        "alt" | "option" => Key::Alt,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        _ => {
            let mut chars = name.chars();
            return match (chars.next(), chars.next()) {
                (Some(c), None) => Ok(Key::Unicode(c.to_ascii_lowercase())),
                _ => Err(format!("unknown key `{name}`")),
            };
        }
    };
    Ok(key)
}

async fn run_command(args: &Args) -> Result<String, String> {
    let command = string(args, "command")?;
    let secs = args
        .get("timeout_secs")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_COMMAND_SECS)
        .clamp(1, MAX_COMMAND_SECS);

    #[cfg(windows)]
    let mut cmd = {
        let mut cmd = tokio::process::Command::new("cmd");
        cmd.arg("/C").raw_arg(&command);
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c").arg(&command);
        cmd
    };
    cmd.stdin(std::process::Stdio::null()).kill_on_drop(true);

    let output = match tokio::time::timeout(Duration::from_secs(secs), cmd.output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(e)) => return Err(format!("could not run the command: {e}")),
        Err(_) => return Err(format!("the command was killed after {secs} seconds")),
    };

    let code = output.status.code().map_or_else(|| "none (terminated)".to_owned(), |c| c.to_string());
    let mut text = format!("exit code: {code}");
    for (label, bytes) in [("stdout", &output.stdout), ("stderr", &output.stderr)] {
        let body = String::from_utf8_lossy(bytes);
        if !body.trim().is_empty() {
            text.push_str(&format!("\n--- {label} ---\n{}", body.trim_end()));
        }
    }
    Ok(text)
}

struct Frame {
    image: RgbaImage,
    left: i32,
    top: i32,
    screen_width: u32,
    screen_height: u32,
}

#[cfg(any(windows, target_os = "macos"))]
fn capture() -> Result<Frame, String> {
    let monitors = xcap::Monitor::all().map_err(|e| format!("could not list monitors: {e}"))?;
    let monitor = monitors
        .iter()
        .find(|m| m.is_primary().unwrap_or(false))
        .or(monitors.first())
        .ok_or("no monitor found")?;
    let image = monitor.capture_image().map_err(|e| format!("could not capture the screen: {e}"))?;
    #[cfg(target_os = "macos")]
    let (screen_width, screen_height) = (
        monitor.width().map_err(|e| format!("could not read display width: {e}"))?,
        monitor.height().map_err(|e| format!("could not read display height: {e}"))?,
    );
    #[cfg(windows)]
    let (screen_width, screen_height) = image.dimensions();
    Ok(Frame { image, left: monitor.x().unwrap_or(0), top: monitor.y().unwrap_or(0), screen_width, screen_height })
}

/// Reads the whole X11 root window. Wayland sessions are not supported.
#[cfg(target_os = "linux")]
fn capture() -> Result<Frame, String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, ImageFormat as XFormat, ImageOrder};

    let (conn, screen_num) = x11rb::connect(None)
        .map_err(|e| format!("could not connect to an X11 display (Wayland sessions are not supported): {e}"))?;
    let setup = conn.setup();
    let screen = &setup.roots[screen_num];
    let (width, height) = (screen.width_in_pixels, screen.height_in_pixels);

    let reply = conn
        .get_image(XFormat::Z_PIXMAP, screen.root, 0, 0, width, height, !0)
        .map_err(|e| format!("could not capture the screen: {e}"))?
        .reply()
        .map_err(|e| format!("could not capture the screen: {e}"))?;

    let format = setup
        .pixmap_formats
        .iter()
        .find(|f| f.depth == reply.depth)
        .ok_or("unsupported screen format")?;
    if format.bits_per_pixel != 32 || setup.image_byte_order != ImageOrder::LSB_FIRST {
        return Err("unsupported screen pixel format".into());
    }

    let (width, height) = (usize::from(width), usize::from(height));
    let mut rgba = Vec::with_capacity(width * height * 4);
    for pixel in reply.data.chunks_exact(4).take(width * height) {
        rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
    }
    let image = RgbaImage::from_raw(width as u32, height as u32, rgba).ok_or("the screen image was incomplete")?;
    Ok(Frame { image, left: 0, top: 0, screen_width: width as u32, screen_height: height as u32 })
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn capture() -> Result<Frame, String> {
    Err("screenshots are not supported on this platform".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrinks_large_screens_keeping_aspect_ratio() {
        assert_eq!(fit(2560, 1440), (1280, 720));
        assert_eq!(fit(1024, 768), (1024, 768));
        assert_eq!(fit(1000, 4000), (320, 1280));
    }

    #[test]
    fn maps_screenshot_points_to_the_screen() {
        let view = View { scale_x: 2.0, scale_y: 2.0, left: 100, top: -50 };
        assert_eq!(view.to_screen(10, 20), (120, -10));
        let retina = View { scale_x: 1.0, scale_y: 0.5, left: 0, top: 0 };
        assert_eq!(retina.to_screen(500, 300), (500, 150));
    }

    #[test]
    fn parses_shortcuts() {
        assert_eq!(parse_keys("Ctrl+Shift+T").unwrap(), (vec![Key::Control, Key::Shift], Key::Unicode('t')));
        assert_eq!(parse_keys("enter").unwrap(), (vec![], Key::Return));
        assert_eq!(parse_keys("ctrl++").unwrap(), (vec![Key::Control], Key::Unicode('+')));
        assert!(parse_keys("hyper+x").is_err());
        assert!(parse_keys("banana").is_err());
        assert!(parse_keys("").is_err());
    }

    #[tokio::test]
    async fn runs_commands_and_reports_output() {
        let mut args = Args::new();
        args.insert("command".into(), json!("echo hello && echo oops 1>&2 && exit 3"));
        let text = run_command(&args).await.unwrap();
        assert!(text.starts_with("exit code: 3"), "{text}");
        assert!(text.contains("hello") && text.contains("oops"));
    }

    #[tokio::test]
    async fn kills_commands_that_run_too_long() {
        let mut args = Args::new();
        args.insert("command".into(), json!(if cfg!(windows) { "ping -n 20 127.0.0.1" } else { "sleep 20" }));
        args.insert("timeout_secs".into(), json!(1));
        assert!(run_command(&args).await.unwrap_err().contains("killed"));
    }

    #[tokio::test]
    async fn mouse_needs_a_screenshot_first() {
        let mut args = Args::new();
        args.insert("x".into(), json!(1));
        args.insert("y".into(), json!(1));
        assert!(Computer::default().target(&args).is_err());
    }
}
