// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Fonts of the cell grid: metrics, rasterised glyphs and their cache.
//!
//! Every cell is shaped on its own, so the font never forms ligatures
//! across cells. A glyph is rendered once per size and style and kept as a
//! coverage mask (or colour image for emoji) positioned relative to its
//! cell. Moritz Code is compiled in; the fonts of the system are only read
//! when a character is missing from it (emoji, CJK, symbols) or another
//! family is configured, which keeps the start fast.

use std::collections::HashMap;
use std::rc::Rc;

use cosmic_text::{
    fontdb, Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Style as FontStyle, SwashCache,
    SwashContent, Weight, Wrap,
};

use crate::boxdraw;

const CODE_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/MoritzCode-Medium.ttf");
const CODE_BOLD: &[u8] = include_bytes!("../../../assets/fonts/MoritzCode-Bold.ttf");

/// The embedded family.
pub const EMBEDDED_FAMILY: &str = "Moritz Code";
/// Glyph caches are kept for this many sizes (zoom steps, output scales).
const SIZE_CACHES: usize = 4;
/// Glyphs outside ASCII kept per size before the cache starts over.
const GLYPH_LIMIT: usize = 8192;

/// Style of a cell's glyph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
}

impl Style {
    fn index(self) -> usize {
        usize::from(self.bold) | usize::from(self.italic) << 1
    }
}

/// Geometry of the grid in device pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellMetrics {
    pub width: i32,
    pub height: i32,
    /// Baseline below the top of the cell.
    pub baseline: i32,
    /// Top of an underline below the top of the cell.
    pub underline: i32,
    /// Top of a strike-through line.
    pub strikeout: i32,
    /// Thickness of lines: underline, box drawing, bar cursor.
    pub stroke: i32,
}

/// A rasterised glyph, positioned relative to the top-left corner of its
/// cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glyph {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    /// `data` holds premultiplied RGBA instead of coverage.
    pub color: bool,
    pub data: Box<[u8]>,
}

impl Glyph {
    fn empty() -> Glyph {
        Glyph {
            left: 0,
            top: 0,
            width: 0,
            height: 0,
            color: false,
            data: Box::default(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct GlyphKey {
    ch: char,
    cluster: Option<Box<str>>,
    style: Style,
    cells: u8,
}

struct SizeCache {
    size_bits: u32,
    metrics: CellMetrics,
    ascii: Vec<Option<Rc<Glyph>>>,
    other: HashMap<GlyphKey, Rc<Glyph>>,
    used: u64,
}

/// A font database with the embedded fonts and the fonts of the system.
/// Building it reads many files, so it can be prepared on another thread
/// and handed to [`Fonts::adopt_system`].
pub struct SystemFonts(fontdb::Database);

impl SystemFonts {
    pub fn load() -> SystemFonts {
        let mut db = embedded_database();
        db.load_system_fonts();
        SystemFonts(db)
    }
}

fn embedded_database() -> fontdb::Database {
    let mut db = fontdb::Database::new();
    db.load_font_data(CODE_MEDIUM.to_vec());
    db.load_font_data(CODE_BOLD.to_vec());
    db.set_monospace_family(EMBEDDED_FAMILY);
    db
}

fn font_system(db: fontdb::Database) -> FontSystem {
    // Characters no chosen font has come from Moritz Groove first.
    FontSystem::new_with_locale_and_db_and_fallback(
        "de-DE".to_owned(),
        db,
        orbit_kit::text::GrooveFirst::new(),
    )
}

/// Font of Debian with coloured emoji.
const EMOJI_FAMILY: &str = "Noto Color Emoji";

/// Whether `text` is an emoji shown in colour: variation selector 16 asks
/// for it, and the pictographs that occupy two cells are shown so by
/// default.
fn wants_emoji(text: &str, cells: u8) -> bool {
    let pictograph = |c: char| matches!(c, '\u{231a}'..='\u{2bff}' | '\u{1f000}'..='\u{1faff}');
    text.contains('\u{fe0f}') || (cells == 2 && text.chars().next().is_some_and(pictograph))
}

/// Fonts and glyph caches shared by all terminals of the process.
pub struct Fonts {
    system: FontSystem,
    swash: SwashCache,
    family: String,
    system_loaded: bool,
    sizes: Vec<SizeCache>,
    tick: u64,
    /// Bumped whenever glyphs may look different (new fonts), so views
    /// know to repaint.
    generation: u64,
}

impl Fonts {
    /// Fonts with `family` as the grid font. A family that is not
    /// installed falls back to the embedded one.
    pub fn new(family: &str) -> Fonts {
        let mut fonts = Fonts {
            system: font_system(embedded_database()),
            swash: SwashCache::new(),
            family: EMBEDDED_FAMILY.to_owned(),
            system_loaded: false,
            sizes: Vec::new(),
            tick: 0,
            generation: 0,
        };
        fonts.set_family(family);
        fonts
    }

    /// The family in use, which is the embedded one when the requested
    /// family does not exist.
    pub fn family(&self) -> &str {
        &self.family
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn system_loaded(&self) -> bool {
        self.system_loaded
    }

    fn has_family(&self, family: &str) -> bool {
        self.system.db().faces().any(|f| {
            f.families
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(family))
        })
    }

    /// Changes the grid font.
    pub fn set_family(&mut self, family: &str) {
        let family = family.trim();
        if family.eq_ignore_ascii_case(&self.family) {
            return;
        }
        if !self.has_family(family) && !self.system_loaded {
            self.adopt_system(SystemFonts::load());
        }
        let chosen = if self.has_family(family) {
            family
        } else {
            tracing::warn!("font family {family:?} is not installed, using {EMBEDDED_FAMILY}");
            EMBEDDED_FAMILY
        };
        if !chosen.eq_ignore_ascii_case(&self.family) {
            self.family = chosen.to_owned();
            self.invalidate();
        }
    }

    /// Makes the fonts of the system available for fallback.
    pub fn adopt_system(&mut self, fonts: SystemFonts) {
        if self.system_loaded {
            return;
        }
        self.system = font_system(fonts.0);
        self.system_loaded = true;
        self.invalidate();
    }

    fn invalidate(&mut self) {
        self.sizes.clear();
        self.swash = SwashCache::new();
        self.generation += 1;
    }

    /// The face of the chosen family for normal or bold text.
    fn face(&self, bold: bool) -> Option<(fontdb::ID, Weight)> {
        let db = self.system.db();
        let id = db.query(&fontdb::Query {
            families: &[fontdb::Family::Name(&self.family)],
            weight: if bold { Weight::BOLD } else { Weight::NORMAL },
            ..fontdb::Query::default()
        })?;
        Some((id, db.face(id)?.weight))
    }

    fn primary(&mut self, bold: bool) -> Option<std::sync::Arc<cosmic_text::Font>> {
        let (id, weight) = self.face(bold)?;
        self.system.get_font(id, weight)
    }

    fn compute_metrics(&mut self, px: f32) -> CellMetrics {
        let fallback = CellMetrics {
            width: (px * 0.6).round().max(1.0) as i32,
            height: (px * 1.3).ceil().max(1.0) as i32,
            baseline: px.round() as i32,
            underline: (px * 1.1).round() as i32,
            strikeout: (px * 0.65).round() as i32,
            stroke: (px / 14.0).round().max(1.0) as i32,
        };
        let Some(font) = self.primary(false) else {
            return fallback;
        };
        let sw = font.as_swash();
        let m = sw.metrics(&[]).scale(px);
        let advance = sw
            .glyph_metrics(&[])
            .scale(px)
            .advance_width(sw.charmap().map('M'));
        if !(advance.is_finite() && advance > 0.0 && m.ascent > 0.0) {
            return fallback;
        }
        let width = advance.round().max(1.0) as i32;
        let natural = m.ascent + m.descent + m.leading;
        let height = natural.ceil().max(1.0) as i32;
        // Centre the line in the cell and put the baseline on a pixel.
        let baseline = ((height as f32 - (m.ascent + m.descent)) / 2.0 + m.ascent).round() as i32;
        let stroke = m.stroke_size.round().max(1.0) as i32;
        let underline = (baseline as f32 - m.underline_offset).round().clamp(
            (baseline + 1) as f32,
            (height - stroke).max(baseline + 1) as f32,
        ) as i32;
        let strikeout = (baseline as f32 - m.strikeout_offset).round() as i32;
        let strikeout = if m.strikeout_offset > 0.0 {
            strikeout
        } else {
            baseline - (m.x_height / 2.0).round() as i32
        };
        CellMetrics {
            width,
            height,
            baseline,
            underline: underline.min(height - 1),
            strikeout: strikeout.clamp(0, height - 1),
            stroke,
        }
    }

    fn cache(&mut self, px: f32) -> usize {
        self.tick += 1;
        let bits = px.to_bits();
        if let Some(i) = self.sizes.iter().position(|c| c.size_bits == bits) {
            self.sizes[i].used = self.tick;
            return i;
        }
        if self.sizes.len() >= SIZE_CACHES {
            if let Some(oldest) = (0..self.sizes.len()).min_by_key(|&i| self.sizes[i].used) {
                self.sizes.swap_remove(oldest);
            }
        }
        let metrics = self.compute_metrics(px);
        self.sizes.push(SizeCache {
            size_bits: bits,
            metrics,
            ascii: vec![None; 128 * 4],
            other: HashMap::new(),
            used: self.tick,
        });
        self.sizes.len() - 1
    }

    /// Cell geometry for a font size in device pixels.
    pub fn metrics(&mut self, px: f32) -> CellMetrics {
        let i = self.cache(px);
        self.sizes[i].metrics
    }

    /// The glyph of a cell: `ch` plus the rest of its grapheme cluster,
    /// spanning `cells` columns (2 for wide characters).
    pub fn glyph(
        &mut self,
        px: f32,
        ch: char,
        cluster: Option<&str>,
        style: Style,
        cells: u8,
    ) -> Rc<Glyph> {
        let i = self.cache(px);
        let ascii = cluster.is_none() && ch.is_ascii() && cells == 1;
        if ascii {
            let slot = ch as usize * 4 + style.index();
            if let Some(g) = &self.sizes[i].ascii[slot] {
                return g.clone();
            }
            let g = Rc::new(self.rasterize(px, self.sizes[i].metrics, ch, None, style, 1));
            self.sizes[i].ascii[slot] = Some(g.clone());
            return g;
        }
        let key = GlyphKey {
            ch,
            cluster: cluster.map(Box::from),
            style,
            cells,
        };
        if let Some(g) = self.sizes[i].other.get(&key) {
            return g.clone();
        }
        let metrics = self.sizes[i].metrics;
        let g = Rc::new(self.rasterize(px, metrics, ch, cluster, style, cells));
        // `rasterize` may have loaded the system fonts, which drops all
        // caches; look the slot up again.
        let i = self.cache(px);
        let cache = &mut self.sizes[i].other;
        if cache.len() >= GLYPH_LIMIT {
            cache.clear();
        }
        cache.insert(key, g.clone());
        g
    }

    fn rasterize(
        &mut self,
        px: f32,
        m: CellMetrics,
        ch: char,
        cluster: Option<&str>,
        style: Style,
        cells: u8,
    ) -> Glyph {
        if cluster.is_none() && boxdraw::handles(ch) {
            let width = (m.width * i32::from(cells.max(1))) as usize;
            if let Some(mask) = boxdraw::draw(ch, width, m.height as usize, m.stroke as usize) {
                return Glyph {
                    left: 0,
                    top: 0,
                    width: mask.width as i32,
                    height: mask.height as i32,
                    color: false,
                    data: mask.data.into_boxed_slice(),
                };
            }
        }
        if ch == ' ' && cluster.is_none() {
            return Glyph::empty();
        }
        let mut text = String::with_capacity(ch.len_utf8() + cluster.map_or(0, str::len));
        text.push(ch);
        if let Some(rest) = cluster {
            text.push_str(rest);
        }
        if !self.system_loaded && !self.covered(&text, style.bold) {
            self.adopt_system(SystemFonts::load());
        }
        let span = (m.width * i32::from(cells.max(1))) as f32;
        let mut size = px;
        let mut style = style;
        let mut placed = Vec::new();
        // Without this the shaper takes the first font that has the
        // character, which is often a black and white one.
        let emoji = wants_emoji(&text, cells) && self.has_family(EMOJI_FAMILY);
        // Characters the grid font has must never come from another
        // font. Where only its regular face has them, the bold request
        // would send the shaper to a foreign font; the regular face is
        // the right answer then.
        let own = !emoji && self.covered(&text, false);
        // A fallback glyph wider than its cells (emoji, CJK in a narrow
        // grid) is shaped a second time at the size that fits.
        let mut fitted = false;
        for _ in 0..4 {
            placed.clear();
            let shaped = self.shape(&text, size, m, style, emoji, &mut placed);
            if own && shaped.foreign && style.bold {
                style.bold = false;
                continue;
            }
            if shaped.missing {
                // No font on the system has the character: the usual
                // replacement box, in the cell like any other glyph.
                return replacement_box(m, cells);
            }
            let width = shaped.width;
            if !fitted && width > span + 0.5 && width > 0.0 {
                size = (px * span / width).max(1.0);
                fitted = true;
                continue;
            }
            let shift = ((span - width) / 2.0).round();
            for p in &mut placed {
                p.x += shift.max(0.0) as i32;
            }
            break;
        }
        compose(&placed)
    }

    /// Whether the grid font has every character of `text`.
    fn covered(&mut self, text: &str, bold: bool) -> bool {
        let Some(font) = self.primary(bold) else {
            return false;
        };
        let map = font.as_swash().charmap();
        text.chars().all(|c| map.map(c) != 0)
    }

    /// Whether a face belongs to the grid font's family.
    fn is_own(&self, id: fontdb::ID) -> bool {
        self.system.db().face(id).is_some_and(|f| {
            f.families
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(&self.family))
        })
    }

    /// Shapes `text` and rasterises its glyphs relative to the cell.
    fn shape(
        &mut self,
        text: &str,
        size: f32,
        m: CellMetrics,
        style: Style,
        emoji: bool,
        out: &mut Vec<Placed>,
    ) -> Shaped {
        let mut buffer = Buffer::new_empty(Metrics::new(size, m.height as f32));
        // A weight the family has: otherwise another font that has it wins.
        let normal = if style.bold {
            Weight::BOLD
        } else {
            Weight::NORMAL
        };
        let weight = self.face(style.bold).map_or(normal, |(_, w)| w);
        let attrs = Attrs::new()
            .family(Family::Name(if emoji {
                EMOJI_FAMILY
            } else {
                &self.family
            }))
            .weight(if emoji { normal } else { weight })
            .style(if style.italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            });
        buffer.set_wrap(Wrap::None);
        buffer.set_size(None, None);
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.system, false);
        let mut shaped = Shaped {
            width: 0.0,
            foreign: false,
            missing: false,
        };
        for run in buffer.layout_runs() {
            shaped.width = shaped.width.max(run.line_w);
            for glyph in run.glyphs {
                shaped.missing |= glyph.glyph_id == 0;
                shaped.foreign |= !self.is_own(glyph.font_id);
                let physical = glyph.physical((0.0, m.baseline as f32), 1.0);
                let Some(image) = self
                    .swash
                    .get_image_uncached(&mut self.system, physical.cache_key)
                else {
                    continue;
                };
                let (w, h) = (image.placement.width as i32, image.placement.height as i32);
                if w == 0 || h == 0 {
                    continue;
                }
                let (color, data) = match image.content {
                    SwashContent::Mask => (false, image.data),
                    SwashContent::Color => (true, premultiply(&image.data)),
                    SwashContent::SubpixelMask => (
                        false,
                        image
                            .data
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .map(|p| {
                                ((u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3) as u8
                            })
                            .collect(),
                    ),
                };
                out.push(Placed {
                    x: physical.x + image.placement.left,
                    y: physical.y - image.placement.top,
                    w,
                    h,
                    color,
                    data,
                });
            }
        }
        shaped
    }
}

/// Result of shaping one cell.
struct Shaped {
    /// Advance of the text.
    width: f32,
    /// A glyph came from a font outside the grid font's family.
    foreign: bool,
    /// A character has no glyph in any font.
    missing: bool,
}

/// A hollow box for a character no font has.
fn replacement_box(m: CellMetrics, cells: u8) -> Glyph {
    let width = m.width * i32::from(cells.max(1));
    let t = m.stroke;
    let (x0, x1) = (t, width - t);
    let (y0, y1) = ((m.baseline - (m.height * 6 / 10)).max(t), m.baseline);
    let (w, h) = ((x1 - x0).max(1), (y1 - y0).max(1));
    let mut data = vec![0u8; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            if x < t || y < t || x >= w - t || y >= h - t {
                data[(y * w + x) as usize] = 255;
            }
        }
    }
    Glyph {
        left: x0,
        top: y0,
        width: w,
        height: h,
        color: false,
        data: data.into_boxed_slice(),
    }
}

struct Placed {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    color: bool,
    data: Vec<u8>,
}

fn premultiply(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for p in rgba.as_chunks::<4>().0 {
        let a = u16::from(p[3]);
        for &c in &p[..3] {
            out.push(((u16::from(c) * a + 127) / 255) as u8);
        }
        out.push(p[3]);
    }
    out
}

/// Joins the glyph images of one cell into a single image.
fn compose(placed: &[Placed]) -> Glyph {
    let Some(first) = placed.first() else {
        return Glyph::empty();
    };
    if placed.len() == 1 {
        return Glyph {
            left: first.x,
            top: first.y,
            width: first.w,
            height: first.h,
            color: first.color,
            data: first.data.clone().into_boxed_slice(),
        };
    }
    let left = placed.iter().map(|p| p.x).min().unwrap_or(0);
    let top = placed.iter().map(|p| p.y).min().unwrap_or(0);
    let right = placed.iter().map(|p| p.x + p.w).max().unwrap_or(0);
    let bottom = placed.iter().map(|p| p.y + p.h).max().unwrap_or(0);
    let (width, height) = (right - left, bottom - top);
    let color = placed.iter().any(|p| p.color);
    let bpp = if color { 4 } else { 1 };
    let mut data = vec![0u8; (width * height) as usize * bpp];
    for p in placed {
        for y in 0..p.h {
            for x in 0..p.w {
                let dst = ((p.y - top + y) * width + (p.x - left + x)) as usize * bpp;
                let src = (y * p.w + x) as usize;
                match (color, p.color) {
                    (false, _) => data[dst] = data[dst].max(p.data[src]),
                    (true, true) => {
                        let s = &p.data[src * 4..src * 4 + 4];
                        let inv = 255 - u16::from(s[3]);
                        for c in 0..4 {
                            let d = u16::from(data[dst + c]);
                            data[dst + c] =
                                (u16::from(s[c]) + (d * inv + 127) / 255).min(255) as u8;
                        }
                    }
                    // A mask next to colour glyphs has no colour of its
                    // own here; a light grey reads on the dark schemes.
                    (true, false) => {
                        let a = u16::from(p.data[src]);
                        let inv = 255 - a;
                        for c in 0..4 {
                            let s = if c == 3 { a } else { a * 220 / 255 };
                            let d = u16::from(data[dst + c]);
                            data[dst + c] = (s + (d * inv + 127) / 255).min(255) as u8;
                        }
                    }
                }
            }
        }
    }
    Glyph {
        left,
        top,
        width,
        height,
        color,
        data: data.into_boxed_slice(),
    }
}

/// Font size in device pixels for a size in points at an output scale.
pub fn pixels(points: f32, scale: f32) -> f32 {
    points * 96.0 / 72.0 * scale
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_are_whole_pixels_and_grow_with_the_size() {
        let mut fonts = Fonts::new(EMBEDDED_FAMILY);
        let mut last = 0;
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let m = fonts.metrics(pixels(11.0, scale));
            assert!(m.width > last, "{m:?}");
            assert!(m.height > m.width && m.baseline < m.height && m.baseline > m.height / 2);
            assert!(
                m.underline > m.baseline && m.underline + m.stroke <= m.height,
                "{m:?}"
            );
            assert!(m.strikeout < m.baseline && m.strikeout > 0);
            last = m.width;
        }
    }

    #[test]
    fn ascii_glyphs_are_cached_and_fit_the_cell() {
        let mut fonts = Fonts::new(EMBEDDED_FAMILY);
        let px = pixels(11.0, 1.0);
        let m = fonts.metrics(px);
        let a = fonts.glyph(px, 'M', None, Style::default(), 1);
        let b = fonts.glyph(px, 'M', None, Style::default(), 1);
        assert!(Rc::ptr_eq(&a, &b));
        assert!(!a.is_empty() && !a.color);
        assert!(
            a.left >= -1 && a.left + a.width <= m.width + 1,
            "{a:?} in {m:?}"
        );
        assert!(a.top >= 0 && a.top + a.height <= m.baseline + 1);
        assert!(fonts.glyph(px, ' ', None, Style::default(), 1).is_empty());
        assert!(
            !fonts.system_loaded(),
            "ASCII must not need the system fonts"
        );
    }

    #[test]
    fn bold_and_italic_differ_from_regular() {
        let mut fonts = Fonts::new(EMBEDDED_FAMILY);
        let px = pixels(11.0, 2.0);
        let regular = fonts.glyph(px, 'a', None, Style::default(), 1);
        let bold = fonts.glyph(
            px,
            'a',
            None,
            Style {
                bold: true,
                italic: false,
            },
            1,
        );
        let italic = fonts.glyph(
            px,
            'a',
            None,
            Style {
                bold: false,
                italic: true,
            },
            1,
        );
        let ink = |g: &Glyph| g.data.iter().map(|&v| u64::from(v)).sum::<u64>();
        assert!(ink(&bold) > ink(&regular));
        assert_ne!(italic.data, regular.data);
    }

    #[test]
    fn box_drawing_fills_the_cell() {
        let mut fonts = Fonts::new(EMBEDDED_FAMILY);
        let px = pixels(11.0, 1.5);
        let m = fonts.metrics(px);
        let g = fonts.glyph(px, '┼', None, Style::default(), 1);
        assert_eq!(
            (g.left, g.top, g.width, g.height),
            (0, 0, m.width, m.height)
        );
        assert!(!fonts.system_loaded());
    }

    #[test]
    fn umlauts_come_from_the_embedded_font() {
        let mut fonts = Fonts::new(EMBEDDED_FAMILY);
        let px = pixels(11.0, 1.0);
        for ch in "äöüÄÖÜß€".chars() {
            assert!(
                !fonts.glyph(px, ch, None, Style::default(), 1).is_empty(),
                "{ch}"
            );
        }
        assert!(!fonts.system_loaded());
    }

    #[test]
    fn unknown_family_falls_back() {
        let fonts = Fonts::new("Gibt Es Nicht Mono 12345");
        assert_eq!(fonts.family(), EMBEDDED_FAMILY);
    }

    #[test]
    fn wide_fallback_glyphs_stay_inside_their_cells() {
        let mut fonts = Fonts::new(EMBEDDED_FAMILY);
        let px = pixels(11.0, 1.0);
        let m = fonts.metrics(px);
        // Whatever the system offers (possibly nothing): never wider than
        // two cells, and the generation tells views to repaint.
        let before = fonts.generation();
        let g = fonts.glyph(px, '漢', None, Style::default(), 2);
        assert!(fonts.system_loaded());
        assert!(fonts.generation() > before);
        assert!(g.left >= -1 && g.left + g.width <= 2 * m.width + 1, "{g:?}");
    }

    #[test]
    fn characters_of_the_grid_font_never_come_from_another_font() {
        let mut fonts = Fonts::new(EMBEDDED_FAMILY);
        fonts.adopt_system(SystemFonts::load());
        let px = pixels(11.0, 1.0);
        let m = fonts.metrics(px);
        let text = "AZaz09 .,;:!?()[]{}<>+-*/=_#@&%$|~^'\"äöüÄÖÜß€";
        for bold in [false, true] {
            for italic in [false, true] {
                let style = Style { bold, italic };
                for ch in text.chars().filter(|c| *c != ' ') {
                    let mut placed = Vec::new();
                    let mut probe = style;
                    let mut shaped = fonts.shape(&ch.to_string(), px, m, probe, false, &mut placed);
                    if shaped.foreign && probe.bold {
                        probe.bold = false;
                        placed.clear();
                        shaped = fonts.shape(&ch.to_string(), px, m, probe, false, &mut placed);
                    }
                    assert!(!shaped.foreign, "{ch:?} {style:?} left the family");
                    assert!(!shaped.missing, "{ch:?} {style:?} is missing");
                }
            }
        }
    }

    #[test]
    fn emoji_are_told_from_text() {
        assert!(wants_emoji("\u{1f600}", 2));
        assert!(wants_emoji("\u{2764}\u{fe0f}", 2));
        assert!(!wants_emoji("\u{2764}", 1), "a heart without selector");
        assert!(!wants_emoji("\u{6f22}", 2));
        let mut fonts = Fonts::new(EMBEDDED_FAMILY);
        fonts.adopt_system(SystemFonts::load());
        if fonts.has_family(EMOJI_FAMILY) {
            let px = pixels(11.0, 1.0);
            for (ch, rest) in [('\u{1f600}', None), ('\u{2764}', Some("\u{fe0f}"))] {
                let g = fonts.glyph(px, ch, rest, Style::default(), 2);
                assert!(g.color, "{ch:?} is not coloured");
            }
        }
    }

    #[test]
    fn a_character_no_font_has_becomes_a_box_in_its_cell() {
        let mut fonts = Fonts::new(EMBEDDED_FAMILY);
        let px = pixels(11.0, 1.5);
        let m = fonts.metrics(px);
        // A private use code point nobody assigns glyphs to.
        let g = fonts.glyph(px, '\u{f8ff0}', None, Style::default(), 1);
        assert!(!g.is_empty() && !g.color);
        assert!(g.left >= 0 && g.left + g.width <= m.width);
        assert!(g.top >= 0 && g.top + g.height <= m.height);
        assert_eq!(fonts.metrics(px), m, "the grid does not move");
    }

    #[test]
    fn compose_joins_masks() {
        let a = Placed {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
            color: false,
            data: vec![200],
        };
        let b = Placed {
            x: 2,
            y: 1,
            w: 1,
            h: 1,
            color: false,
            data: vec![100],
        };
        let g = compose(&[a, b]);
        assert_eq!((g.left, g.top, g.width, g.height), (0, 0, 3, 2));
        assert_eq!(&*g.data, &[200, 0, 0, 0, 0, 100]);
        assert!(compose(&[]).is_empty());
    }

    #[test]
    fn point_sizes_convert_to_pixels() {
        assert!((pixels(12.0, 1.0) - 16.0).abs() < 1e-4);
        assert!((pixels(12.0, 1.5) - 24.0).abs() < 1e-4);
    }
}
