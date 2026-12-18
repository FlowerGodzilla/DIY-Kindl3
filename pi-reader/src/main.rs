//! Pi Reader: an offline touch PDF reader for a Raspberry Pi Zero 2 W and an HDMI
//! touch screen. PDFs are copied onto the SD card from a computer; there is no
//! network code at all.
//!
//!   main thread   - SDL2 on KMS/DRM, touch input, all drawing
//!   render thread - runs the OS's Poppler tools to rasterise pages (render.rs)

mod gfx;
mod input;
mod library;
mod render;
mod state;
mod ui;

use sdl2::event::Event;
use sdl2::keyboard::Scancode;
use sdl2::mouse::MouseButton;
use sdl2::pixels::Color;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

/// SDL reports errors as several different types; turn them all into text.
fn sdl<T, E: std::fmt::Display>(result: Result<T, E>) -> Result<T, String> {
    result.map_err(|e| format!("SDL: {e}"))
}

fn main() {
    if let Err(e) = run() {
        eprintln!("pi-reader: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let library = PathBuf::from(env_or("READER_LIBRARY", "/boot/firmware/library"));
    let data = PathBuf::from(env_or("READER_DATA", "/var/lib/pi-reader"));
    let font_path = env_or("READER_FONT", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf");
    let sleep_secs: u64 = env_or("READER_SLEEP_SECS", "300")
        .parse()
        .map_err(|_| "READER_SLEEP_SECS must be a number")?;
    let sleep_after = Duration::from_secs(sleep_secs); // 0 = never blank the screen
    let windowed = std::env::var_os("READER_WINDOWED").is_some(); // for testing on a PC
    let _ = std::fs::create_dir_all(&data);

    sdl2::hint::set("SDL_TOUCH_MOUSE_EVENTS", "0"); // fingers arrive as finger events only
    sdl2::hint::set("SDL_RENDER_SCALE_QUALITY", "1"); // smooth scaling while pinching
    let context = sdl(sdl2::init())?;
    let video = sdl(context.video())?;
    let ttf = sdl(sdl2::ttf::init())?;
    context.mouse().show_cursor(false);

    let mode = sdl(video.current_display_mode(0))?;
    let (win_w, win_h) = if windowed { (1024, 600) } else { (mode.w as u32, mode.h as u32) };
    let mut builder = video.window("pi-reader", win_w, win_h);
    if !windowed {
        builder.fullscreen_desktop();
    }
    let window = sdl(builder.build())?;
    let canvas = sdl(window.into_canvas().accelerated().present_vsync().build())?;
    let (w, h) = sdl(canvas.output_size())?;
    let info = canvas.info();
    let limit = info.max_texture_width.min(info.max_texture_height);
    let tile = if limit == 0 { 1024 } else { limit.min(1024) };

    // Three text sizes scaled to the screen's shorter side: 0 small, 1 medium, 2 large.
    let unit = w.min(h) as f32;
    let mut fonts = Vec::new();
    for share in [0.036, 0.048, 0.062] {
        let font = sdl(ttf.load_font(&font_path, (unit * share) as u16));
        fonts.push(font.map_err(|e| format!("{e} (font {font_path})"))?);
    }
    let mut gfx = gfx::Gfx::new(canvas, fonts, w as f32, h as f32, tile);

    let (job_tx, job_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    render::spawn((w, h), job_rx, done_tx);

    let state = state::State::load(data.join("state.txt"));
    let mut app = ui::App::new(library, state, job_tx, done_rx);
    let mut touch = input::Touch::new(w as f32);
    let mut events = sdl(context.event_pump())?;
    let (fw, fh) = (w as f32, h as f32);
    let mut last_input = Instant::now();
    let mut asleep = false;

    'main: loop {
        // Animating: run flat out (vsync paces us). Waiting on a render: check back
        // quickly. Otherwise sleep until a finger arrives.
        let wait_ms = if asleep {
            250
        } else if app.animating() {
            0
        } else if app.waiting() {
            4
        } else {
            250
        };
        let first = if wait_ms > 0 { events.wait_event_timeout(wait_ms) } else { None };
        let mut woke = false;
        for event in first.into_iter().chain(events.poll_iter()) {
            let gesture = match event {
                Event::Quit { .. } => break 'main,
                Event::KeyDown { scancode: Some(Scancode::Escape), .. } => break 'main,
                Event::FingerDown { finger_id, x, y, .. } => touch.down(finger_id, x * fw, y * fh),
                Event::FingerMotion { finger_id, x, y, .. } => touch.motion(finger_id, x * fw, y * fh),
                Event::FingerUp { finger_id, .. } => touch.up(finger_id),
                // The mouse stands in for one finger when testing on a PC.
                Event::MouseButtonDown { mouse_btn: MouseButton::Left, x, y, .. } => {
                    touch.down(-1, x as f32, y as f32)
                }
                Event::MouseMotion { mousestate, x, y, .. } if mousestate.left() => {
                    touch.motion(-1, x as f32, y as f32)
                }
                Event::MouseButtonUp { mouse_btn: MouseButton::Left, .. } => touch.up(-1),
                Event::Window { .. } => {
                    app.dirty = true;
                    continue;
                }
                _ => continue,
            };
            last_input = Instant::now();
            if asleep {
                woke = true;
            } else if let Some(gesture) = gesture {
                app.gesture(gesture, &gfx);
            }
        }

        if woke {
            // The touch that wakes the screen does nothing else.
            asleep = false;
            touch.reset();
            app.dirty = true;
        }
        if !asleep && !sleep_after.is_zero() && last_input.elapsed() >= sleep_after {
            asleep = true;
            app.save();
            gfx.canvas.set_draw_color(Color::RGB(0, 0, 0));
            gfx.canvas.clear();
            gfx.canvas.present();
        }
        if asleep {
            continue;
        }

        app.tick(&gfx);
        if app.dirty || app.animating() {
            app.draw(&mut gfx);
            gfx.canvas.present();
            app.dirty = false;
        }
    }

    app.save();
    Ok(())
}
