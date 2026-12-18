//! Drawing helpers: cached text, and page bitmaps split into GPU-sized tiles.

use sdl2::pixels::{Color, PixelFormatEnum};
use sdl2::rect::Rect;
use sdl2::render::{Canvas, Texture, TextureCreator};
use sdl2::ttf::Font;
use sdl2::video::{Window, WindowContext};
use std::collections::HashMap;

/// One rendered page. The GPU limits how large a single texture can be, so big
/// (zoomed) bitmaps are uploaded as a grid of tiles and drawn edge to edge.
pub struct PageTex {
    pub w: u32,
    pub h: u32,
    tiles: Vec<(Rect, Texture)>,
}

impl PageTex {
    pub fn new(tc: &TextureCreator<WindowContext>, w: u32, h: u32, rgba: &[u8], tile: u32) -> Result<PageTex, String> {
        if w == 0 || h == 0 || rgba.len() < w as usize * h as usize * 4 {
            return Err("malformed page bitmap".to_owned());
        }
        let pitch = w as usize * 4;
        let mut page = PageTex { w, h, tiles: Vec::new() };
        for y in (0..h).step_by(tile as usize) {
            for x in (0..w).step_by(tile as usize) {
                let (tw, th) = (tile.min(w - x), tile.min(h - y));
                // ABGR8888 is SDL's name for bytes in R, G, B, A order on this CPU.
                let mut texture = match tc.create_texture_static(PixelFormatEnum::ABGR8888, tw, th) {
                    Ok(texture) => texture,
                    Err(e) => {
                        page.destroy();
                        return Err(format!("creating texture: {e}"));
                    }
                };
                // Keeping the full bitmap's pitch lets SDL read the tile's rows in place.
                let from = y as usize * pitch + x as usize * 4;
                if let Err(e) = texture.update(None, &rgba[from..], pitch) {
                    unsafe { texture.destroy() };
                    page.destroy();
                    return Err(format!("uploading texture: {e}"));
                }
                page.tiles.push((Rect::new(x as i32, y as i32, tw, th), texture));
            }
        }
        Ok(page)
    }

    /// Draws the page scaled into the given screen rectangle.
    pub fn draw(&self, canvas: &mut Canvas<Window>, x: f32, y: f32, w: f32, h: f32) {
        let (sx, sy) = (w / self.w as f32, h / self.h as f32);
        for (tile, texture) in &self.tiles {
            // Round both edges of every tile the same way so neighbours meet exactly.
            let left = (x + tile.left() as f32 * sx).round() as i32;
            let right = (x + tile.right() as f32 * sx).round() as i32;
            let top = (y + tile.top() as f32 * sy).round() as i32;
            let bottom = (y + tile.bottom() as f32 * sy).round() as i32;
            if right > left && bottom > top {
                let target = Rect::new(left, top, (right - left) as u32, (bottom - top) as u32);
                let _ = canvas.copy(texture, None, target);
            }
        }
    }

    /// Textures are freed by hand (the `unsafe_textures` feature); call this exactly once.
    pub fn destroy(self) {
        for (_, texture) in self.tiles {
            unsafe { texture.destroy() };
        }
    }
}

pub struct Gfx<'ttf> {
    pub canvas: Canvas<Window>,
    pub tc: TextureCreator<WindowContext>,
    pub w: f32,
    pub h: f32,
    /// The screen's shorter side: the unit all layout sizes are derived from.
    pub u: f32,
    /// Largest tile edge for page textures.
    pub tile: u32,
    fonts: Vec<Font<'ttf, 'static>>,
    text: HashMap<(String, usize, (u8, u8, u8)), (Texture, u32, u32)>,
}

impl<'ttf> Gfx<'ttf> {
    pub fn new(canvas: Canvas<Window>, fonts: Vec<Font<'ttf, 'static>>, w: f32, h: f32, tile: u32) -> Self {
        let tc = canvas.texture_creator();
        Gfx { canvas, tc, w, h, u: w.min(h), tile, fonts, text: HashMap::new() }
    }

    pub fn clear(&mut self, color: Color) {
        self.canvas.set_draw_color(color);
        self.canvas.clear();
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Color) {
        if w >= 1.0 && h >= 1.0 {
            self.canvas.set_draw_color(color);
            let _ = self.canvas.fill_rect(Rect::new(x as i32, y as i32, w as u32, h as u32));
        }
    }

    /// Draws one line with its top-left corner at (x, y), cut off at `max_w`.
    /// Rendered strings are cached, so scrolling a list costs no font work.
    pub fn text(&mut self, size: usize, color: Color, text: &str, x: f32, y: f32, max_w: f32) {
        if text.is_empty() || max_w < 1.0 {
            return;
        }
        if self.text.len() > 300 {
            self.forget_text();
        }
        let key = (text.to_owned(), size, color.rgb());
        if !self.text.contains_key(&key) {
            let Ok(surface) = self.fonts[size].render(text).blended(color) else { return };
            let Ok(texture) = self.tc.create_texture_from_surface(&surface) else { return };
            let query = texture.query();
            self.text.insert(key.clone(), (texture, query.width, query.height));
        }
        let (texture, w, h) = &self.text[&key];
        let w = (*w).min(max_w as u32);
        let _ = self.canvas.copy(texture, Rect::new(0, 0, w, *h), Rect::new(x as i32, y as i32, w, *h));
    }

    pub fn text_centered(&mut self, size: usize, color: Color, text: &str, cx: f32, cy: f32, max_w: f32) {
        let (w, h) = self.fonts[size].size_of(text).unwrap_or((0, 0));
        self.text(size, color, text, cx - (w as f32).min(max_w) / 2.0, cy - h as f32 / 2.0, max_w);
    }

    pub fn forget_text(&mut self) {
        for (_, (texture, _, _)) in self.text.drain() {
            unsafe { texture.destroy() };
        }
    }
}
