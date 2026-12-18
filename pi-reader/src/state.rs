//! Reading progress and settings in a small text file: a "night=0/1" line, then one
//! "<page> TAB <pages> TAB <library>/<book>.pdf" line per book.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq)]
pub struct Progress {
    pub page: usize,
    pub pages: usize,
}

pub struct State {
    pub night: bool,
    pub books: HashMap<String, Progress>,
    path: PathBuf,
    unsaved_since: Option<Instant>,
}

impl State {
    pub fn load(path: PathBuf) -> State {
        let mut state = State { night: false, books: HashMap::new(), path, unsaved_since: None };
        let text = fs::read_to_string(&state.path).unwrap_or_default();
        for line in text.lines() {
            if let Some(value) = line.strip_prefix("night=") {
                state.night = value == "1";
                continue;
            }
            let mut parts = line.splitn(3, '\t');
            if let (Some(page), Some(pages), Some(key)) = (parts.next(), parts.next(), parts.next()) {
                if let (Ok(page), Ok(pages)) = (page.parse(), pages.parse()) {
                    state.books.insert(key.to_owned(), Progress { page, pages });
                }
            }
        }
        state
    }

    pub fn mark_unsaved(&mut self) {
        self.unsaved_since.get_or_insert_with(Instant::now);
    }

    /// Writes to disk if anything changed. Unless forced, changes are batched for a
    /// few seconds so that flipping through pages does not hammer the SD card.
    pub fn save(&mut self, force: bool) {
        let Some(since) = self.unsaved_since else { return };
        if !force && since.elapsed() < Duration::from_secs(3) {
            return;
        }
        self.unsaved_since = None;
        let mut text = format!("night={}\n", u8::from(self.night));
        for (key, progress) in &self.books {
            text.push_str(&format!("{}\t{}\t{key}\n", progress.page, progress.pages));
        }
        // Write a temp file and rename it, so a power cut cannot leave half a file.
        let temp = self.path.with_extension("tmp");
        let written = fs::write(&temp, text).and_then(|_| fs::rename(&temp, &self.path));
        if let Err(e) = written {
            eprintln!("could not save reading progress: {e}");
        }
    }
}
