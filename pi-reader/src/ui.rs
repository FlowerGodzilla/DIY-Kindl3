//! The screens (libraries, books, reader) and the reader's scrolling, page turns
//! and zoom.

use crate::gfx::{Gfx, PageTex};
use crate::input::Gesture;
use crate::library;
use crate::render::{Done, Job, Req};
use crate::state::{Progress, State};
use sdl2::pixels::Color;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color { r, g, b, a: 255 }
}

const BLACK: Color = rgb(0, 0, 0);
const PANEL: Color = rgb(14, 14, 14);
const LINE: Color = rgb(40, 40, 40);
const INK: Color = rgb(210, 210, 210);
const DIM: Color = rgb(120, 120, 120);
const ACCENT: Color = rgb(232, 163, 61);

// Layout, as shares of the screen's shorter side, so portrait and landscape both work.
const BAR: f32 = 0.13;
const ROW: f32 = 0.13;
const FOOT: f32 = 0.07;

const MAX_ZOOM: f32 = 4.0;
const MOVE_SECS: f32 = 0.22;
/// "Pan as far up as it goes": clamped to the real limit when the page is drawn.
const TOP: f32 = 1.0e6;
const HINT: &str = "Add PDFs: copy folders into \"library\" on the SD card";

enum Screen {
    Libraries,
    Books(String),
}

struct Row {
    name: String,
    title: String,
    detail: String,
}

fn count(n: usize) -> String {
    format!("{n} PDF{}", if n == 1 { "" } else { "s" })
}

/// File name without its ".pdf" ending (list_books guarantees the ending is there).
fn title_of(book: &str) -> String {
    book[..book.len().saturating_sub(4)].to_owned()
}

pub struct App {
    root: PathBuf,
    state: State,
    jobs: Sender<Job>,
    done: Receiver<Done>,
    screen: Screen,
    rows: Vec<Row>,
    scroll: f32,
    fling: f32,
    /// The open book, drawn over the list screen it was opened from.
    reader: Option<Reader>,
    next_doc: u64,
    power_armed: Option<Instant>,
    powering_off: bool,
    last_tick: Instant,
    /// Set whenever the screen needs redrawing; the main loop clears it.
    pub dirty: bool,
}

impl App {
    pub fn new(root: PathBuf, state: State, jobs: Sender<Job>, done: Receiver<Done>) -> App {
        let mut app = App {
            root,
            state,
            jobs,
            done,
            screen: Screen::Libraries,
            rows: Vec::new(),
            scroll: 0.0,
            fling: 0.0,
            reader: None,
            next_doc: 0,
            power_armed: None,
            powering_off: false,
            last_tick: Instant::now(),
            dirty: true,
        };
        app.refresh();
        app
    }

    /// True while something moves on its own (a fling, a scroll step or a page turn).
    pub fn animating(&self) -> bool {
        self.fling != 0.0 || self.reader.as_ref().is_some_and(Reader::moving)
    }

    /// True while the render thread owes us a page.
    pub fn waiting(&self) -> bool {
        self.reader.as_ref().is_some_and(Reader::waiting)
    }

    pub fn save(&mut self) {
        self.record_progress();
        self.state.save(true);
    }

    /// Re-reads the folder behind the current list screen.
    fn refresh(&mut self) {
        let rows: Option<Vec<Row>> = match &self.screen {
            Screen::Libraries => {
                let mut rows = Vec::new();
                // PDFs dropped next to the folders instead of inside one.
                let loose = library::list_books(&self.root, "").map_or(0, |books| books.len());
                if loose > 0 {
                    rows.push(Row { name: String::new(), title: "Unsorted".to_owned(), detail: count(loose) });
                }
                for name in library::list_libraries(&self.root) {
                    let books = library::list_books(&self.root, &name).map_or(0, |books| books.len());
                    rows.push(Row { title: name.clone(), detail: count(books), name });
                }
                Some(rows)
            }
            Screen::Books(lib) => library::list_books(&self.root, lib).map(|books| {
                books
                    .into_iter()
                    .map(|book| {
                        let size = book.size as f64 / 1_048_576.0;
                        let detail = match self.state.books.get(&format!("{lib}/{}", book.name)) {
                            Some(p) if p.pages > 0 => format!("Page {} of {} · {size:.1} MB", p.page + 1, p.pages),
                            _ => format!("Not started · {size:.1} MB"),
                        };
                        Row { title: title_of(&book.name), detail, name: book.name }
                    })
                    .collect()
            }),
        };
        match rows {
            Some(rows) => self.rows = rows,
            None => {
                self.screen = Screen::Libraries;
                return self.refresh();
            }
        }
        self.dirty = true;
    }

    pub fn gesture(&mut self, gesture: Gesture, g: &Gfx) {
        self.dirty = true;
        if self.powering_off {
            return;
        }
        if self.reader.is_some() {
            let bar = g.u * BAR;
            let outcome = self.reader.as_mut().map(|r| r.gesture(gesture, g.w, g.h, bar));
            match outcome {
                Some(Outcome::Back) => self.close_reader(),
                Some(Outcome::ToggleNight) => {
                    self.state.night = !self.state.night;
                    self.state.mark_unsaved();
                    let night = self.state.night;
                    if let Some(reader) = self.reader.as_mut() {
                        reader.set_night(night);
                    }
                }
                _ => {}
            }
            self.record_progress();
            return;
        }

        let (bar, row_h, foot) = (g.u * BAR, g.u * ROW, g.u * FOOT);
        match gesture {
            Gesture::Tap { x, y } => {
                self.fling = 0.0;
                let armed = self.power_armed.take().is_some_and(|t| t.elapsed() < Duration::from_secs(4));
                let in_books = matches!(self.screen, Screen::Books(_));
                if y < bar {
                    if in_books && x < g.w * 0.35 {
                        self.screen = Screen::Libraries;
                        self.scroll = 0.0;
                        self.refresh();
                    } else if !in_books && x > g.w * 0.6 {
                        // Powering off takes two taps, so a stray touch cannot do it.
                        if armed {
                            self.power_off();
                        } else {
                            self.power_armed = Some(Instant::now());
                        }
                    }
                } else if y < g.h - foot {
                    let index = ((y - bar + self.scroll) / row_h) as usize;
                    let Some(name) = self.rows.get(index).map(|row| row.name.clone()) else { return };
                    let library = match &self.screen {
                        Screen::Books(lib) => Some(lib.clone()),
                        Screen::Libraries => None,
                    };
                    match library {
                        Some(lib) => self.open(&lib, name),
                        None => {
                            self.screen = Screen::Books(name);
                            self.scroll = 0.0;
                            self.refresh();
                        }
                    }
                }
            }
            Gesture::Drag { dy, .. } => {
                self.fling = 0.0;
                self.scroll -= dy;
                self.clamp_scroll(g);
            }
            Gesture::DragEnd { vy, .. } => self.fling = -vy,
            _ => {}
        }
    }

    fn clamp_scroll(&mut self, g: &Gfx) {
        let max = (self.rows.len() as f32 * g.u * ROW - (g.h - g.u * (BAR + FOOT))).max(0.0);
        let clamped = self.scroll.clamp(0.0, max);
        if clamped != self.scroll {
            self.fling = 0.0;
        }
        self.scroll = clamped;
    }

    fn open(&mut self, lib: &str, book: String) {
        self.next_doc += 1;
        let key = format!("{lib}/{book}");
        let page = self.state.books.get(&key).map_or(0, |p| p.page);
        let path = library::book_path(&self.root, lib, &book);
        let _ = self.jobs.send(Job::Open { doc: self.next_doc, path });
        self.reader = Some(Reader::new(self.next_doc, &book, key, page, self.state.night, self.jobs.clone()));
    }

    fn close_reader(&mut self) {
        self.record_progress();
        if let Some(reader) = self.reader.take() {
            let _ = self.jobs.send(Job::Close);
            reader.destroy();
        }
        self.state.save(true);
        self.refresh();
    }

    fn record_progress(&mut self) {
        let Some(reader) = &self.reader else { return };
        if reader.pages == 0 {
            return;
        }
        let now = Progress { page: reader.page, pages: reader.pages };
        if self.state.books.get(&reader.key) != Some(&now) {
            self.state.books.insert(reader.key.clone(), now);
            self.state.mark_unsaved();
        }
    }

    /// Shuts the Pi down cleanly so the SD card can be taken out.
    fn power_off(&mut self) {
        self.save();
        self.powering_off = true;
        // Allowed without a password by the sudoers rule that install.sh adds.
        if let Err(e) = Command::new("sudo").args(["-n", "/usr/bin/systemctl", "poweroff"]).spawn() {
            eprintln!("could not power off: {e}");
        }
    }

    /// Once per loop: finished renders, animations, autosave.
    pub fn tick(&mut self, g: &Gfx) {
        let dt = self.last_tick.elapsed().as_secs_f32().min(0.05);
        self.last_tick = Instant::now();

        // Uploading a bitmap to the GPU takes a few milliseconds: take one per loop,
        // and none while a page is sliding or scrolling on its own.
        if !self.reader.as_ref().is_some_and(|r| r.anim.is_some()) {
            if let Ok(done) = self.done.try_recv() {
                if let Some(reader) = self.reader.as_mut() {
                    reader.on_done(done, g);
                    self.dirty = true;
                }
            }
        }
        if let Some(reader) = self.reader.as_mut() {
            if reader.tick(dt) {
                self.dirty = true;
            }
        }
        if self.fling != 0.0 {
            self.scroll += self.fling * dt;
            self.fling *= 0.94_f32.powf(dt * 60.0);
            if self.fling.abs() < 40.0 {
                self.fling = 0.0;
            }
            self.clamp_scroll(g);
            self.dirty = true;
        }
        self.record_progress();
        self.state.save(false);
    }

    pub fn draw(&mut self, g: &mut Gfx) {
        if self.powering_off {
            g.clear(BLACK);
            g.text_centered(1, INK, "Powering off...", g.w / 2.0, g.h * 0.45, g.w * 0.9);
            g.text_centered(0, DIM, "Wait 15 seconds before unplugging", g.w / 2.0, g.h * 0.58, g.w * 0.9);
            return;
        }
        match self.reader.as_mut() {
            Some(reader) => reader.draw(g),
            None => self.draw_list(g),
        }
    }

    fn draw_list(&self, g: &mut Gfx) {
        let (w, h) = (g.w, g.h);
        let (bar, row_h, foot, pad) = (g.u * BAR, g.u * ROW, g.u * FOOT, g.u * 0.05);
        g.clear(BLACK);

        let mut y = bar - self.scroll;
        for row in &self.rows {
            if y + row_h > bar && y < h - foot {
                g.text(1, INK, &row.title, pad, y + row_h * 0.14, w - 2.0 * pad);
                g.text(0, DIM, &row.detail, pad, y + row_h * 0.56, w - 2.0 * pad);
                g.rect(pad, y + row_h - 1.0, w - 2.0 * pad, 1.0, LINE);
            }
            y += row_h;
        }
        if self.rows.is_empty() {
            g.text_centered(1, DIM, "Nothing here yet", w / 2.0, h * 0.45, w - 2.0 * pad);
        }

        // Header and footer go on last so the rows scroll underneath them.
        g.rect(0.0, 0.0, w, bar, PANEL);
        g.rect(0.0, h - foot, w, foot, PANEL);
        match &self.screen {
            Screen::Books(lib) => {
                g.text(1, ACCENT, "< Back", pad, bar * 0.32, w * 0.3);
                let title = if lib.is_empty() { "Unsorted" } else { lib.as_str() };
                g.text_centered(2, INK, title, w / 2.0, bar / 2.0, w * 0.45);
            }
            Screen::Libraries => {
                g.text(2, INK, "Libraries", pad, bar * 0.25, w * 0.5);
                let armed = self.power_armed.is_some_and(|t| t.elapsed() < Duration::from_secs(4));
                let (label, color) = if armed { ("Tap again to power off", ACCENT) } else { ("Power off", DIM) };
                g.text_centered(1, color, label, w * 0.8, bar / 2.0, w * 0.38);
            }
        }
        g.text_centered(0, DIM, HINT, w / 2.0, h - foot / 2.0, w - 2.0 * pad);
    }
}

enum Outcome {
    Stay,
    Back,
    ToggleNight,
}

#[derive(Clone, Copy)]
enum Motion {
    /// The page sliding sideways; `step` is the page change applied when it lands.
    Slide { from: f32, to: f32, step: i64 },
    /// The page scrolling up or down by a screenful.
    Scroll { from: f32, to: f32 },
}

/// What the current one-finger drag does, decided by its first movement.
#[derive(Clone, Copy, PartialEq)]
enum Axis {
    Turn,
    Scroll,
    Free,
}

struct Reader {
    doc: u64,
    title: String,
    key: String,
    page: usize,
    /// 0 until the render thread has opened the file.
    pages: usize,
    night: bool,
    jobs: Sender<Job>,
    /// Width-fitted textures for the current page and its neighbours.
    fit: HashMap<usize, PageTex>,
    /// A higher-resolution copy of the current page while zoomed in: (page, zoom, texture).
    sharp: Option<(usize, u32, PageTex)>,
    sharp_broken: bool,
    failed: HashSet<usize>,
    wanted: Vec<Req>,
    zoom: f32,
    /// Offset of the page from centre. Positive y shows the top of a tall page.
    pan: (f32, f32),
    pinch_from: Option<f32>,
    drag: Option<Axis>,
    fling: f32,
    /// Horizontal offset during a page turn; negative while the next page slides in.
    slide: f32,
    anim: Option<(Motion, Instant)>,
    overlay: bool,
    error: Option<String>,
}

impl Reader {
    fn new(doc: u64, book: &str, key: String, page: usize, night: bool, jobs: Sender<Job>) -> Reader {
        Reader {
            doc,
            title: title_of(book),
            key,
            page,
            pages: 0,
            night,
            jobs,
            fit: HashMap::new(),
            sharp: None,
            sharp_broken: false,
            failed: HashSet::new(),
            wanted: Vec::new(),
            zoom: 1.0,
            pan: (0.0, TOP),
            pinch_from: None,
            drag: None,
            fling: 0.0,
            slide: 0.0,
            anim: None,
            overlay: false,
            error: None,
        }
    }

    fn waiting(&self) -> bool {
        self.error.is_none() && (self.pages == 0 || !self.wanted.is_empty())
    }

    fn moving(&self) -> bool {
        self.anim.is_some() || self.fling != 0.0
    }

    fn zoom_milli(&self) -> u32 {
        ((self.zoom * 20.0).round() * 50.0) as u32
    }

    /// Tells the render thread what is still missing, most urgent first: this page,
    /// a sharp copy if zoomed in, then the neighbours so page turns are instant.
    fn request(&mut self) {
        if self.pages == 0 {
            return;
        }
        let page = self.page;
        let mut reqs = Vec::new();
        for wanted in [Some(page), Some(page + 1), page.checked_sub(1), Some(page + 2)].into_iter().flatten() {
            if wanted < self.pages && !self.fit.contains_key(&wanted) && !self.failed.contains(&wanted) {
                reqs.push(Req { page: wanted, zoom_milli: 1000, night: self.night });
            }
        }
        let zoom_milli = self.zoom_milli();
        let have_sharp = matches!(&self.sharp, Some((p, z, _)) if *p == page && *z == zoom_milli);
        let zoomed = zoom_milli > 1000 && self.pinch_from.is_none();
        if zoomed && !have_sharp && !self.sharp_broken && !self.failed.contains(&page) {
            let after_current = usize::from(reqs.first().is_some_and(|r| r.page == page));
            reqs.insert(after_current, Req { page, zoom_milli, night: self.night });
        }
        if reqs != self.wanted {
            self.wanted = reqs.clone();
            let _ = self.jobs.send(Job::Want { doc: self.doc, reqs });
        }
    }

    fn on_done(&mut self, done: Done, g: &Gfx) {
        match done {
            Done::Opened { doc, pages } if doc == self.doc => {
                self.pages = pages;
                self.page = self.page.min(pages.saturating_sub(1));
            }
            Done::Failed { doc, error } if doc == self.doc => self.error = Some(error),
            Done::PageError { doc, req } if doc == self.doc => {
                self.failed.insert(req.page);
            }
            Done::Page { doc, req, width, height, rgba } if doc == self.doc && req.night == self.night => {
                let nearby = req.page + 1 >= self.page && req.page <= self.page + 2;
                let as_fit = req.zoom_milli == 1000 && nearby;
                let as_sharp = req.zoom_milli > 1000 && req.page == self.page;
                if as_fit || as_sharp {
                    match PageTex::new(&g.tc, width, height, &rgba, g.tile) {
                        Ok(texture) if as_fit => {
                            if let Some(old) = self.fit.insert(req.page, texture) {
                                old.destroy();
                            }
                        }
                        Ok(texture) => {
                            if let Some((_, _, old)) = self.sharp.replace((req.page, req.zoom_milli, texture)) {
                                old.destroy();
                            }
                        }
                        Err(e) => {
                            // Stop asking, or we would re-render the same page forever.
                            eprintln!("page {}: {e}", req.page + 1);
                            if as_fit {
                                self.failed.insert(req.page);
                            } else {
                                self.sharp_broken = true;
                            }
                        }
                    }
                }
            }
            _ => {} // a late answer for a book that is no longer open
        }
        self.request();
    }

    fn drop_sharp(&mut self) {
        if let Some((_, _, texture)) = self.sharp.take() {
            texture.destroy();
        }
    }

    fn drop_textures(&mut self) {
        for (_, texture) in self.fit.drain() {
            texture.destroy();
        }
        self.drop_sharp();
    }

    fn destroy(mut self) {
        self.drop_textures();
    }

    fn set_night(&mut self, night: bool) {
        self.night = night;
        self.drop_textures();
        self.failed.clear();
        self.request();
    }

    /// Bookkeeping after `self.page` changed. Going backwards lands at the bottom
    /// of the previous page; otherwise a page starts at its top.
    fn page_changed(&mut self, backwards: bool) {
        let page = self.page;
        let stale: Vec<usize> = self.fit.keys().copied().filter(|p| *p + 1 < page || *p > page + 2).collect();
        for p in stale {
            if let Some(texture) = self.fit.remove(&p) {
                texture.destroy();
            }
        }
        if self.sharp.as_ref().is_some_and(|(p, _, _)| *p != page) {
            self.drop_sharp();
        }
        self.pan.1 = if backwards { -TOP } else { TOP };
        self.fling = 0.0;
        self.request();
    }

    /// How far the current page can pan up or down from centre (0 if it fits).
    fn reach_y(&self, h: f32) -> f32 {
        self.fit.get(&self.page).map_or(0.0, |t| ((t.h as f32 * self.zoom - h) / 2.0).max(0.0))
    }

    /// Starts sliding to the next (+1) or previous (-1) page, or back into place (0).
    fn turn(&mut self, step: i64, w: f32) {
        let target = self.page as i64 + step;
        let step = if target >= 0 && target < self.pages as i64 { step } else { 0 };
        let motion = Motion::Slide { from: self.slide, to: -(step as f32) * w, step };
        self.anim = Some((motion, Instant::now()));
    }

    /// A tap on the right (+1) or left (-1) edge: move a screenful within a tall
    /// page, or turn the page once its end is already on screen.
    fn advance(&mut self, dir: f32, w: f32, h: f32) {
        let reach = self.reach_y(h);
        let pan = self.pan.1.clamp(-reach, reach);
        let target = (pan - dir * h * 0.85).clamp(-reach, reach);
        if (target - pan).abs() > 2.0 {
            self.anim = Some((Motion::Scroll { from: pan, to: target }, Instant::now()));
        } else {
            self.turn(dir as i64, w);
        }
    }

    fn finish_motion(&mut self) {
        match self.anim.take() {
            Some((Motion::Slide { step, .. }, _)) => {
                self.slide = 0.0;
                if step != 0 {
                    self.page = (self.page as i64 + step) as usize;
                    self.page_changed(step < 0);
                }
            }
            Some((Motion::Scroll { to, .. }, _)) => self.pan.1 = to,
            None => {}
        }
    }

    /// Advances flings and animations; true while anything is moving.
    fn tick(&mut self, dt: f32) -> bool {
        let mut moving = false;
        if self.fling != 0.0 {
            self.pan.1 += self.fling * dt;
            self.fling *= 0.94_f32.powf(dt * 60.0);
            if self.fling.abs() < 40.0 {
                self.fling = 0.0;
            }
            moving = true;
        }
        let (motion, started) = match self.anim {
            Some(anim) => anim,
            None => return moving,
        };
        let t = (started.elapsed().as_secs_f32() / MOVE_SECS).min(1.0);
        let ease = 1.0 - (1.0 - t).powi(3);
        match motion {
            Motion::Slide { from, to, .. } => self.slide = from + (to - from) * ease,
            Motion::Scroll { from, to } => self.pan.1 = from + (to - from) * ease,
        }
        if t >= 1.0 {
            self.finish_motion();
        }
        true
    }

    fn gesture(&mut self, gesture: Gesture, w: f32, h: f32, bar: f32) -> Outcome {
        match gesture {
            Gesture::Tap { x, y } => {
                // A tap during a page turn completes it at once, so rapid taps flip fast.
                self.finish_motion();
                self.fling = 0.0;
                self.drag = None;
                if self.error.is_some() {
                    return Outcome::Back;
                }
                if !self.overlay {
                    // Outer thirds move through the book; the middle brings up the controls.
                    if x < w * 0.3 {
                        self.advance(-1.0, w, h);
                    } else if x > w * 0.7 {
                        self.advance(1.0, w, h);
                    } else {
                        self.overlay = true;
                    }
                } else if y < bar {
                    if x < w * 0.35 {
                        return Outcome::Back;
                    }
                } else if y > h - bar {
                    if x < w * 0.5 {
                        return Outcome::ToggleNight;
                    }
                    self.zoom = 1.0;
                    self.pan.0 = 0.0;
                    self.drop_sharp();
                    self.request();
                } else if y > h - 2.0 * bar {
                    // The progress bar: tap along it to jump through the book.
                    if self.pages > 1 {
                        let share = ((x - w * 0.05) / (w * 0.9)).clamp(0.0, 1.0);
                        self.page = (share * (self.pages - 1) as f32).round() as usize;
                        self.page_changed(false);
                    }
                } else {
                    self.overlay = false;
                }
            }
            Gesture::Drag { dx, dy } if !self.overlay && self.anim.is_none() => {
                self.fling = 0.0;
                let first = if self.zoom > 1.0 {
                    Axis::Free
                } else if dx.abs() > dy.abs() || self.reach_y(h) == 0.0 {
                    Axis::Turn
                } else {
                    Axis::Scroll
                };
                match *self.drag.get_or_insert(first) {
                    Axis::Free => self.pan = (self.pan.0 + dx, self.pan.1 + dy),
                    Axis::Scroll => self.pan.1 += dy,
                    Axis::Turn => {
                        // The page follows the finger; it resists where there is no page to turn to.
                        let moved = self.slide + dx;
                        let no_page = (moved > 0.0 && self.page == 0) || (moved < 0.0 && self.page + 1 >= self.pages);
                        self.slide += if no_page { dx * 0.25 } else { dx };
                    }
                }
            }
            Gesture::DragEnd { vx, vy } => match self.drag.take() {
                Some(Axis::Turn) if self.anim.is_none() => {
                    let step = if self.slide < -w * 0.18 || (self.slide < 0.0 && vx < -700.0) {
                        1
                    } else if self.slide > w * 0.18 || (self.slide > 0.0 && vx > 700.0) {
                        -1
                    } else {
                        0
                    };
                    self.turn(step, w);
                }
                Some(Axis::Scroll) | Some(Axis::Free) => self.fling = vy,
                _ => {}
            },
            Gesture::Pinch { scale, cx, cy } if !self.overlay => {
                self.finish_motion();
                self.slide = 0.0;
                self.drag = None;
                self.fling = 0.0;
                let from = *self.pinch_from.get_or_insert(self.zoom);
                let zoom = (from * scale).clamp(1.0, MAX_ZOOM);
                // Keep the spot between the fingers still while the page grows around it.
                // The GPU stretches the existing texture; a sharp copy follows on release.
                let k = zoom / self.zoom;
                self.pan = (
                    (cx - w / 2.0) * (1.0 - k) + self.pan.0 * k,
                    (cy - h / 2.0) * (1.0 - k) + self.pan.1 * k,
                );
                self.zoom = zoom;
            }
            Gesture::PinchEnd => {
                self.pinch_from = None;
                if self.zoom < 1.05 {
                    self.zoom = 1.0;
                    self.pan.0 = 0.0;
                }
                self.request();
            }
            _ => {}
        }
        Outcome::Stay
    }

    fn draw(&mut self, g: &mut Gfx) {
        let (w, h) = (g.w, g.h);
        g.clear(BLACK);
        if let Some(error) = &self.error {
            g.text_centered(1, INK, "This PDF could not be opened", w / 2.0, h * 0.36, w * 0.9);
            g.text_centered(0, DIM, error, w / 2.0, h * 0.5, w * 0.9);
            g.text_centered(0, ACCENT, "Tap to go back", w / 2.0, h * 0.64, w * 0.9);
            return;
        }
        if self.pages == 0 {
            g.text_centered(1, DIM, "Opening...", w / 2.0, h / 2.0, w * 0.9);
            return;
        }
        // Keep the pan inside the page now that its size is known.
        if let Some(fit) = self.fit.get(&self.page) {
            let reach_x = ((fit.w as f32 * self.zoom - w) / 2.0).max(0.0);
            let reach_y = ((fit.h as f32 * self.zoom - h) / 2.0).max(0.0);
            let pan = (self.pan.0.clamp(-reach_x, reach_x), self.pan.1.clamp(-reach_y, reach_y));
            if pan.1 != self.pan.1 {
                self.fling = 0.0; // hit the top or bottom of the page
            }
            self.pan = pan;
        }
        self.draw_page(g, self.page, self.slide, self.pan.1);
        if self.slide < 0.0 {
            self.draw_page(g, self.page + 1, self.slide + w, TOP);
        }
        if self.slide > 0.0 && self.page > 0 {
            self.draw_page(g, self.page - 1, self.slide - w, -TOP);
        }
        if self.overlay {
            self.draw_overlay(g);
        }
    }

    fn draw_page(&self, g: &mut Gfx, page: usize, shift: f32, pan_y: f32) {
        if page >= self.pages {
            return;
        }
        let (w, h) = (g.w, g.h);
        let Some(fit) = self.fit.get(&page) else {
            let note = if self.failed.contains(&page) { "This page could not be drawn" } else { "Loading..." };
            g.text_centered(1, DIM, note, w / 2.0 + shift, h / 2.0, w * 0.9);
            return;
        };
        let (page_w, page_h) = (fit.w as f32 * self.zoom, fit.h as f32 * self.zoom);
        let reach = |size: f32, view: f32| ((size - view) / 2.0).max(0.0);
        let x = (w - page_w) / 2.0 + self.pan.0.clamp(-reach(page_w, w), reach(page_w, w)) + shift;
        let y = (h - page_h) / 2.0 + pan_y.clamp(-reach(page_h, h), reach(page_h, h));
        let texture = match &self.sharp {
            Some((p, _, sharp)) if *p == page => sharp,
            _ => fit,
        };
        texture.draw(&mut g.canvas, x, y, page_w, page_h);
    }

    fn draw_overlay(&self, g: &mut Gfx) {
        let (w, h) = (g.w, g.h);
        let (bar, pad) = (g.u * BAR, w * 0.05);
        g.rect(0.0, 0.0, w, bar, PANEL);
        g.text(1, ACCENT, "< Back", pad, bar * 0.32, w * 0.3);
        g.text_centered(0, INK, &self.title, w * 0.62, bar / 2.0, w * 0.66);

        g.rect(0.0, h - 2.0 * bar, w, 2.0 * bar, PANEL);
        let share = if self.pages > 1 { self.page as f32 / (self.pages - 1) as f32 } else { 1.0 };
        let label = format!("Page {} of {}", self.page + 1, self.pages);
        g.text_centered(0, INK, &label, w / 2.0, h - 1.68 * bar, w);
        g.rect(pad, h - 1.3 * bar, w - 2.0 * pad, 6.0, LINE);
        g.rect(pad, h - 1.3 * bar, (w - 2.0 * pad) * share, 6.0, ACCENT);

        let mode = if self.night { "Day mode" } else { "Night mode" };
        g.text_centered(1, INK, mode, w * 0.25, h - bar * 0.5, w * 0.45);
        let fit_color = if self.zoom > 1.0 { INK } else { DIM };
        g.text_centered(1, fit_color, "Fit width", w * 0.75, h - bar * 0.5, w * 0.45);
    }
}
