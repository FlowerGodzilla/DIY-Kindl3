//! Touch handling: turns raw finger events into taps, drags (with release
//! velocity in pixels/second) and two-finger pinches.
//!
//! NOTE: this is a reconstruction written to match how main.rs and ui.rs call it.
//! If you still have your original input.rs from the earlier version, use that.

use std::collections::HashMap;
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gesture {
    Tap { x: f32, y: f32 },
    /// Movement since the previous Drag event.
    Drag { dx: f32, dy: f32 },
    /// Finger lifted after a drag; velocity in pixels per second.
    DragEnd { vx: f32, vy: f32 },
    /// `scale` is relative to the start of the pinch; (cx, cy) is the midpoint.
    Pinch { scale: f32, cx: f32, cy: f32 },
    PinchEnd,
}

pub struct Touch {
    /// Movement under this many pixels still counts as a tap.
    slop: f32,
    fingers: HashMap<i64, (f32, f32)>,
    start: (f32, f32),
    last: (f32, f32),
    last_time: Instant,
    velocity: (f32, f32),
    moved: bool,
    pinching: bool,
    /// After a pinch, the remaining finger is ignored until everything is lifted.
    ignore_rest: bool,
    start_dist: f32,
}

fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

impl Touch {
    pub fn new(screen_w: f32) -> Touch {
        Touch {
            slop: (screen_w * 0.012).max(8.0),
            fingers: HashMap::new(),
            start: (0.0, 0.0),
            last: (0.0, 0.0),
            last_time: Instant::now(),
            velocity: (0.0, 0.0),
            moved: false,
            pinching: false,
            ignore_rest: false,
            start_dist: 1.0,
        }
    }

    pub fn reset(&mut self) {
        self.fingers.clear();
        self.moved = false;
        self.pinching = false;
        self.ignore_rest = false;
        self.velocity = (0.0, 0.0);
    }

    fn two_fingers(&self) -> Option<((f32, f32), (f32, f32))> {
        let mut it = self.fingers.values();
        Some((*it.next()?, *it.next()?))
    }

    pub fn down(&mut self, id: i64, x: f32, y: f32) -> Option<Gesture> {
        if self.fingers.is_empty() {
            self.start = (x, y);
            self.last = (x, y);
            self.last_time = Instant::now();
            self.velocity = (0.0, 0.0);
            self.moved = false;
            self.pinching = false;
            self.ignore_rest = false;
        }
        self.fingers.insert(id, (x, y));
        if self.fingers.len() == 2 && !self.pinching {
            if let Some((a, b)) = self.two_fingers() {
                self.pinching = true;
                self.ignore_rest = true;
                self.start_dist = dist(a, b).max(1.0);
            }
        }
        None
    }

    pub fn motion(&mut self, id: i64, x: f32, y: f32) -> Option<Gesture> {
        if !self.fingers.contains_key(&id) {
            return None;
        }
        self.fingers.insert(id, (x, y));

        if self.pinching {
            let (a, b) = self.two_fingers()?;
            return Some(Gesture::Pinch {
                scale: dist(a, b) / self.start_dist,
                cx: (a.0 + b.0) / 2.0,
                cy: (a.1 + b.1) / 2.0,
            });
        }
        if self.ignore_rest || self.fingers.len() != 1 {
            return None;
        }
        if !self.moved && dist(self.start, (x, y)) < self.slop {
            return None;
        }
        self.moved = true;
        let (dx, dy) = (x - self.last.0, y - self.last.1);
        let dt = self.last_time.elapsed().as_secs_f32().max(0.001);
        // Smooth the velocity so one jittery sample does not decide a fling.
        self.velocity.0 = self.velocity.0 * 0.5 + (dx / dt) * 0.5;
        self.velocity.1 = self.velocity.1 * 0.5 + (dy / dt) * 0.5;
        self.last = (x, y);
        self.last_time = Instant::now();
        Some(Gesture::Drag { dx, dy })
    }

    pub fn up(&mut self, id: i64) -> Option<Gesture> {
        let (x, y) = self.fingers.remove(&id)?;
        if self.pinching {
            // The pinch ends as soon as one finger leaves.
            self.pinching = false;
            if self.fingers.is_empty() {
                self.ignore_rest = false;
            }
            return Some(Gesture::PinchEnd);
        }
        if self.ignore_rest {
            if self.fingers.is_empty() {
                self.ignore_rest = false;
            }
            return None;
        }
        if !self.fingers.is_empty() {
            return None;
        }
        if self.moved {
            // A finger that stopped before lifting should not fling.
            let stale = self.last_time.elapsed().as_secs_f32() > 0.08;
            let (vx, vy) = if stale { (0.0, 0.0) } else { self.velocity };
            Some(Gesture::DragEnd { vx, vy })
        } else {
            Some(Gesture::Tap { x, y })
        }
    }
}
