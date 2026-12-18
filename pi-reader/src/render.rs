//! Page rasterisation with the operating system's own PDF engine: Poppler's
//! `pdfinfo` and `pdftoppm` from the `poppler-utils` package. Each page is drawn by
//! a short-lived child process started from this thread, so neither a slow page nor
//! a broken PDF can stall or crash the touch UI.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};

/// Upper bound on one rendered bitmap (zoomed pages included), to fit in 512 MB of RAM.
const MAX_PIXELS: f32 = 6_000_000.0;
/// A page that takes longer than this is given up on.
const TIMEOUT_SECS: &str = "60";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Req {
    pub page: usize,
    /// 1000 = the page fitted to the screen's width, 2000 = twice that, and so on.
    pub zoom_milli: u32,
    pub night: bool,
}

pub enum Job {
    Open { doc: u64, path: PathBuf },
    /// Everything the UI is still missing, most urgent first. It replaces any earlier
    /// list, which is how renders for pages already flipped past get cancelled.
    Want { doc: u64, reqs: Vec<Req> },
    Close,
}

pub enum Done {
    Opened { doc: u64, pages: usize },
    Failed { doc: u64, error: String },
    Page { doc: u64, req: Req, width: u32, height: u32, rgba: Vec<u8> },
    PageError { doc: u64, req: Req },
}

struct Doc {
    id: u64,
    path: PathBuf,
    /// Page sizes in points; only used to keep zoomed renders inside MAX_PIXELS.
    sizes: Vec<(f32, f32)>,
}

pub fn spawn(view: (u32, u32), jobs: Receiver<Job>, done: Sender<Done>) {
    std::thread::Builder::new()
        .name("render".into())
        .spawn(move || run(view, jobs, done))
        .expect("could not start the render thread");
}

fn run(view: (u32, u32), jobs: Receiver<Job>, done: Sender<Done>) {
    // Page images pass through RAM (/dev/shm), never through the SD card.
    let ram = Path::new("/dev/shm");
    let scratch_dir = if ram.is_dir() { ram.to_path_buf() } else { std::env::temp_dir() };
    let scratch = scratch_dir.join(format!("pi-reader-{}", std::process::id()));

    let mut open: Option<Doc> = None;
    let mut todo: VecDeque<Req> = VecDeque::new();
    let mut just_sent: Option<Req> = None;

    loop {
        // Sleep while there is nothing to draw; otherwise only collect what arrived
        // while the last page was rendering.
        let mut waiting = if todo.is_empty() {
            match jobs.recv() {
                Ok(job) => Some(job),
                Err(_) => return,
            }
        } else {
            None
        };
        loop {
            let job = match waiting.take() {
                Some(job) => job,
                None => match jobs.try_recv() {
                    Ok(job) => job,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                },
            };
            match job {
                Job::Open { doc, path } => {
                    todo.clear();
                    let reply = match page_sizes(&path) {
                        Ok(sizes) => {
                            let pages = sizes.len();
                            open = Some(Doc { id: doc, path, sizes });
                            Done::Opened { doc, pages }
                        }
                        Err(error) => {
                            open = None;
                            Done::Failed { doc, error }
                        }
                    };
                    let _ = done.send(reply);
                }
                Job::Want { doc, reqs } => {
                    if open.as_ref().is_some_and(|d| d.id == doc) {
                        // A list written before the UI received our last page may
                        // still ask for it; do not draw it twice.
                        todo = reqs.into_iter().filter(|r| Some(*r) != just_sent).collect();
                    }
                }
                Job::Close => {
                    todo.clear();
                    open = None;
                }
            }
        }
        just_sent = None;

        let (Some(req), Some(doc)) = (todo.pop_front(), open.as_ref()) else {
            continue;
        };
        let reply = match render(doc, req, view, &scratch) {
            Ok((width, height, rgba)) => Done::Page { doc: doc.id, req, width, height, rgba },
            Err(e) => {
                eprintln!("page {} failed to render: {e}", req.page + 1);
                Done::PageError { doc: doc.id, req }
            }
        };
        just_sent = Some(req);
        let _ = done.send(reply);
    }
}

/// Runs one Poppler tool on a PDF, under `timeout` so a pathological file cannot
/// hang this thread. Arguments go straight to the program; no shell is involved.
fn poppler(tool: &str, args: &[&str], pdf: &Path, output_root: Option<&Path>) -> Result<Vec<u8>, String> {
    let mut command = Command::new("timeout");
    command.arg(TIMEOUT_SECS).arg(tool).args(args).arg(pdf);
    if let Some(root) = output_root {
        command.arg(root);
    }
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run {tool}: {e}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        let message = String::from_utf8_lossy(&output.stderr);
        Err(message.lines().next().unwrap_or("the PDF tool failed").to_owned())
    }
}

/// The page count and each page's size in points, read from `pdfinfo`.
fn page_sizes(pdf: &Path) -> Result<Vec<(f32, f32)>, String> {
    let summary = String::from_utf8_lossy(&poppler("pdfinfo", &[], pdf, None)?).into_owned();
    let pages: usize = summary
        .lines()
        .find_map(|line| line.strip_prefix("Pages:"))
        .and_then(|value| value.trim().parse().ok())
        .ok_or("pdfinfo did not report a page count")?;
    if pages == 0 {
        return Err("this PDF has no pages".to_owned());
    }

    // With a page range, pdfinfo prints lines such as
    // "Page    3 size: 595.28 x 841.89 pts (A4)" and "Page    3 rot:  90".
    let last = pages.to_string();
    let detail = poppler("pdfinfo", &["-f", "1", "-l", last.as_str()], pdf, None).unwrap_or_default();
    let detail = String::from_utf8_lossy(&detail).into_owned();
    let mut sizes = vec![(612.0_f32, 792.0_f32); pages];
    for line in detail.lines() {
        let Some(rest) = line.strip_prefix("Page") else { continue };
        let mut words = rest.split_whitespace();
        let mut word = words.next();
        let mut index = 0; // "Page size:" without a number means page 1
        if let Some(number) = word.and_then(|w| w.parse::<usize>().ok()) {
            index = number.saturating_sub(1);
            word = words.next();
        }
        if index >= pages {
            continue;
        }
        match word {
            Some("size:") => {
                let w = words.next().and_then(|v| v.parse::<f32>().ok());
                let h = words.nth(1).and_then(|v| v.parse::<f32>().ok()); // skips the "x"
                if let (Some(w), Some(h)) = (w, h) {
                    if w > 0.0 && h > 0.0 {
                        sizes[index] = (w, h);
                    }
                }
            }
            // The size line comes first; a quarter turn swaps width and height.
            Some("rot:") => {
                if matches!(words.next(), Some("90") | Some("270")) {
                    sizes[index] = (sizes[index].1, sizes[index].0);
                }
            }
            _ => {}
        }
    }
    Ok(sizes)
}

fn render(doc: &Doc, req: Req, view: (u32, u32), scratch: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    let (page_w, page_h) = doc.sizes.get(req.page).copied().unwrap_or((612.0, 792.0));
    // Zoom 1.0 fits the page to the screen's width; a taller page scrolls.
    let mut width = view.0 as f32 * req.zoom_milli as f32 / 1000.0;
    let pixels = width * width * page_h / page_w;
    if pixels > MAX_PIXELS {
        width *= (MAX_PIXELS / pixels).sqrt();
    }
    let width = (width.round() as u32).max(1).to_string();
    let number = (req.page + 1).to_string();

    // "-scale-to-y -1" keeps the page's own proportions; "-singlefile" writes exactly
    // <scratch>.ppm.
    let args = [
        "-f", number.as_str(), "-l", number.as_str(), "-singlefile",
        "-scale-to-x", width.as_str(), "-scale-to-y", "-1",
    ];
    poppler("pdftoppm", &args, &doc.path, Some(scratch))?;
    let file = scratch.with_extension("ppm");
    let data = fs::read(&file).map_err(|e| format!("no page image: {e}"))?;
    let _ = fs::remove_file(&file);
    parse_ppm(&data, req.night).ok_or_else(|| "unreadable page image".to_owned())
}

/// Reads the next whitespace-separated word of a PPM header.
fn token<'a>(data: &'a [u8], pos: &mut usize) -> Option<&'a str> {
    while data.get(*pos)?.is_ascii_whitespace() {
        *pos += 1;
    }
    let start = *pos;
    while !data.get(*pos)?.is_ascii_whitespace() {
        *pos += 1;
    }
    std::str::from_utf8(&data[start..*pos]).ok()
}

/// Converts a binary PPM ("P6", width, height, 255, then RGB bytes) to RGBA.
fn parse_ppm(data: &[u8], night: bool) -> Option<(u32, u32, Vec<u8>)> {
    let mut pos = 0;
    if token(data, &mut pos)? != "P6" {
        return None;
    }
    let width: usize = token(data, &mut pos)?.parse().ok()?;
    let height: usize = token(data, &mut pos)?.parse().ok()?;
    if token(data, &mut pos)? != "255" {
        return None;
    }
    let bytes = width.checked_mul(height)?.checked_mul(3)?;
    let rgb = data.get(pos + 1..(pos + 1).checked_add(bytes)?)?; // one byte follows "255"
    let mut rgba = Vec::with_capacity(width * height * 4);
    // Night mode: white paper becomes black, ink becomes a soft grey.
    let tone = |v: u8| if night { ((255 - v) as u16 * 210 / 255) as u8 } else { v };
    for pixel in rgb.chunks_exact(3) {
        rgba.extend_from_slice(&[tone(pixel[0]), tone(pixel[1]), tone(pixel[2]), 255]);
    }
    Some((width as u32, height as u32, rgba))
}
