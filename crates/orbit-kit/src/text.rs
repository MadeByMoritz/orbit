// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! Text layout and rasterisation with the embedded Moritz fonts.
//!
//! One [`TextRenderer`] owns the shared `FontSystem`, the glyph image cache and
//! a cache of shaped lines, so repainting unchanged text never shapes again.

use std::collections::HashMap;
use std::sync::OnceLock;

use cosmic_text::{
    fontdb, Attrs, Buffer, Ellipsize, EllipsizeHeightLimit, Fallback, Family, FontSystem, Metrics,
    PlatformFallback, Shaping, SwashCache, SwashContent, Weight, Wrap,
};
use tiny_skia::Pixmap;

use crate::geom::IRect;
use crate::theme::Rgba;

const BEAT_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/MoritzBeat-Medium.ttf");
const BEAT_SEMIBOLD: &[u8] = include_bytes!("../../../assets/fonts/MoritzBeat-SemiBold.ttf");
const BEAT_BOLD: &[u8] = include_bytes!("../../../assets/fonts/MoritzBeat-Bold.ttf");
const CODE_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/MoritzCode-Medium.ttf");
const PULSE_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/MoritzPulse-Regular.ttf");
const PULSE_BOLD: &[u8] = include_bytes!("../../../assets/fonts/MoritzPulse-Bold.ttf");

/// Family name of the UI font.
pub const UI_FAMILY: &str = "Moritz Beat";
/// Family name of the monospace font.
pub const MONO_FAMILY: &str = "Moritz Code";
/// Display face of headings.
pub const DISPLAY_FAMILY: &str = "Moritz Pulse";
/// Serif family for reading text.
pub const SERIF_FAMILY: &str = "Moritz Rhythm";
/// The font behind the others: other scripts, mathematics and symbols. It
/// is not compiled in but comes with the fonts of the system.
pub const FALLBACK_FAMILY: &str = "Moritz Groove";
/// Emoji in colour, from Debian's `fonts-noto-color-emoji`. The Moritz
/// fonts have none; the symbols Moritz Groove has (❤, ✈, ★) stay its own.
pub const EMOJI_FAMILY: &str = "Noto Color Emoji";
const RHYTHM: [&[u8]; 4] = [
    include_bytes!("../../../assets/fonts/MoritzRhythm-Regular.ttf"),
    include_bytes!("../../../assets/fonts/MoritzRhythm-Italic.ttf"),
    include_bytes!("../../../assets/fonts/MoritzRhythm-Bold.ttf"),
    include_bytes!("../../../assets/fonts/MoritzRhythm-BoldItalic.ttf"),
];

/// Line box height relative to the font size.
const LINE_HEIGHT_FACTOR: f32 = 1.25;
/// Shaped lines kept around before unused ones are dropped.
const LINE_CACHE_LIMIT: usize = 2048;

/// The cut that comes closest to a weight. Only weights that exist may be
/// asked for: otherwise a font of the system that has it wins over ours.
fn nearest_cut(cuts: &[u16], weight: u16) -> u16 {
    cuts.iter()
        .copied()
        .min_by_key(|c| c.abs_diff(weight))
        .unwrap_or(weight)
}

/// Which face to use for a piece of text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontSpec {
    pub mono: bool,
    pub weight: u16,
    /// Size in logical pixels.
    pub size: f32,
}

impl FontSpec {
    pub const fn ui(size: f32) -> Self {
        Self {
            mono: false,
            weight: 400,
            size,
        }
    }

    pub const fn ui_semibold(size: f32) -> Self {
        Self {
            mono: false,
            weight: 600,
            size,
        }
    }

    /// The display face (Moritz Pulse) for headings, bold or regular.
    ///
    /// [`FontSpec`] has no family field, so code that builds specs with
    /// struct literals keeps compiling; the display face is marked by a
    /// weight one above the hundred (401, 701) instead.
    pub const fn display(size: f32, bold: bool) -> Self {
        Self {
            mono: false,
            weight: if bold { 701 } else { 401 },
            size,
        }
    }

    /// Reading face, using the same reserved weight convention as display.
    pub const fn serif(size: f32, bold: bool, italic: bool) -> Self {
        Self {
            mono: false,
            size,
            weight: (if bold { 700 } else { 400 }) + if italic { 3 } else { 2 },
        }
    }
    /// Whether this selects Moritz Rhythm.
    pub const fn is_serif(&self) -> bool {
        !self.mono && matches!(self.weight, 402 | 403 | 702 | 703)
    }

    /// Whether this spec selects the display face, see [`Self::display`].
    pub const fn is_display(&self) -> bool {
        !self.mono && self.weight % 100 == 1
    }

    /// Emoji as pictures in colour, also those characters that are drawn
    /// as plain signs in running text (❤, ✈). For places that show emoji
    /// on purpose, like a chooser. Marked by a reserved weight like
    /// [`Self::display`].
    pub const fn emoji(size: f32) -> Self {
        Self {
            mono: false,
            weight: 404,
            size,
        }
    }

    /// Whether this spec selects the emoji font, see [`Self::emoji`].
    pub const fn is_emoji(&self) -> bool {
        !self.mono && self.weight == 404
    }

    /// Height of one line box in logical pixels.
    pub fn line_height(&self) -> f32 {
        (self.size * LINE_HEIGHT_FACTOR).ceil()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct LineKey {
    text: String,
    mono: bool,
    weight: u16,
    size_bits: u32,
    scale_bits: u32,
    /// Ellipsis width in device pixels, `u32::MAX` for none.
    max_width: u32,
}

struct CachedLine {
    buffer: Buffer,
    /// Width in device pixels.
    width: f32,
    used: u64,
}

/// Where a line of text goes, in device pixels of the target pixmap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextTarget {
    /// Top-left corner of the line box.
    pub x: i32,
    pub y: i32,
    /// Only pixels inside this rectangle are touched.
    pub clip: IRect,
}

/// Owns the font database, the glyph cache and the shaped line cache.
///
/// The Moritz fonts are compiled into the binary, so text renders
/// identically no matter which fonts are installed. Only characters they
/// lack (other scripts, emoji) come from the fonts of the system, which are
/// read when the first such character shows up.
pub struct TextRenderer {
    fonts: FontSystem,
    /// The fonts of the system are in `fonts`.
    system: bool,
    cache: SwashCache,
    lines: HashMap<LineKey, CachedLine>,
    generation: u64,
}

impl Default for TextRenderer {
    fn default() -> Self {
        Self::new()
    }
}

fn embedded_database() -> fontdb::Database {
    let mut db = fontdb::Database::new();
    for data in [
        BEAT_MEDIUM,
        BEAT_SEMIBOLD,
        BEAT_BOLD,
        CODE_MEDIUM,
        PULSE_REGULAR,
        PULSE_BOLD,
    ] {
        db.load_font_data(data.to_vec());
    }
    for data in RHYTHM {
        db.load_font_data(data.to_vec());
    }
    db.set_serif_family(SERIF_FAMILY);
    db.set_sans_serif_family(UI_FAMILY);
    db.set_monospace_family(MONO_FAMILY);
    db
}

/// The list of all fonts, read once for all windows of the process. It
/// holds where the files are, not their contents.
static SYSTEM_FONTS: OnceLock<fontdb::Database> = OnceLock::new();

/// Which fonts step in for characters the chosen font lacks: Moritz Groove
/// before everything else, then what the platform is known to have.
pub struct GrooveFirst {
    common: Vec<&'static str>,
}

impl GrooveFirst {
    pub fn new() -> Self {
        // Emoji come in colour before any other font offers them in grey.
        let mut common = vec![FALLBACK_FAMILY, EMOJI_FAMILY];
        common.extend_from_slice(PlatformFallback.common_fallback());
        Self { common }
    }
}

impl Default for GrooveFirst {
    fn default() -> Self {
        Self::new()
    }
}

impl Fallback for GrooveFirst {
    fn common_fallback(&self) -> &[&'static str] {
        &self.common
    }

    fn forbidden_fallback(&self) -> &[&'static str] {
        PlatformFallback.forbidden_fallback()
    }

    /// Fonts made for one script only are still found afterwards, when
    /// Moritz Groove does not have the script.
    fn script_fallback(&self, _script: unicode_script::Script, _locale: &str) -> &[&'static str] {
        &[FALLBACK_FAMILY]
    }
}

fn font_system(db: fontdb::Database) -> FontSystem {
    FontSystem::new_with_locale_and_db_and_fallback("de-DE".to_owned(), db, GrooveFirst::new())
}

impl TextRenderer {
    pub fn new() -> Self {
        Self {
            fonts: font_system(embedded_database()),
            system: false,
            cache: SwashCache::new(),
            lines: HashMap::new(),
            generation: 0,
        }
    }

    /// Whether a family with this name is available.
    pub fn has_family(&self, name: &str) -> bool {
        self.fonts
            .db()
            .faces()
            .any(|face| face.families.iter().any(|(family, _)| family == name))
    }

    /// Mark the start of a new frame; lines not used for a while are dropped
    /// once the cache grows beyond its limit.
    pub fn next_frame(&mut self) {
        self.generation += 1;
        if self.lines.len() > LINE_CACHE_LIMIT {
            let keep_from = self.generation.saturating_sub(2);
            self.lines.retain(|_, line| line.used >= keep_from);
        }
    }

    /// Add the fonts of the system to the own ones.
    fn load_system_fonts(&mut self) {
        let db = SYSTEM_FONTS.get_or_init(|| {
            let mut db = embedded_database();
            db.load_system_fonts();
            // The tests see the fonts of this repository, installed or not.
            if cfg!(test) {
                db.load_fonts_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/fonts"));
            }
            db.set_serif_family(SERIF_FAMILY);
            db
        });
        self.fonts = font_system(db.clone());
        // Both name fonts by their place in the replaced list.
        self.cache = SwashCache::new();
        self.lines.clear();
        self.system = true;
    }

    fn line(
        &mut self,
        text: &str,
        font: FontSpec,
        max_width: Option<f32>,
        scale: f32,
    ) -> &mut CachedLine {
        if !self.system
            && !text.is_ascii()
            && self
                .shaped(text, font, max_width, scale)
                .buffer
                .layout_runs()
                .any(|run| run.glyphs.iter().any(|g| g.glyph_id == 0))
        {
            self.load_system_fonts();
        }
        self.shaped(text, font, max_width, scale)
    }

    fn shaped(
        &mut self,
        text: &str,
        font: FontSpec,
        max_width: Option<f32>,
        scale: f32,
    ) -> &mut CachedLine {
        let max_px = max_width.map(|w| (w * scale).max(1.0).round());
        let key = LineKey {
            text: text.to_owned(),
            mono: font.mono,
            weight: font.weight,
            size_bits: font.size.to_bits(),
            scale_bits: scale.to_bits(),
            max_width: max_px.map_or(u32::MAX, |w| w as u32),
        };
        let generation = self.generation;
        let fonts = &mut self.fonts;
        let line = self.lines.entry(key).or_insert_with(|| {
            let size = font.size * scale;
            let metrics = Metrics::new(size, (size * LINE_HEIGHT_FACTOR).ceil());
            let mut buffer = Buffer::new(fonts, metrics);
            let (family, cuts, weight) = if font.mono {
                (MONO_FAMILY, &[500][..], font.weight)
            } else if font.is_serif() {
                (SERIF_FAMILY, &[400, 700][..], font.weight / 100 * 100)
            } else if font.is_display() {
                (DISPLAY_FAMILY, &[400, 700][..], font.weight - 1)
            } else if font.is_emoji() {
                (EMOJI_FAMILY, &[400][..], 400)
            } else {
                (UI_FAMILY, &[500, 600, 700][..], font.weight)
            };
            let attrs = Attrs::new()
                .family(Family::Name(family))
                .style(if font.is_serif() && font.weight % 100 == 3 {
                    cosmic_text::Style::Italic
                } else {
                    cosmic_text::Style::Normal
                })
                .weight(Weight(nearest_cut(cuts, weight)));
            let mut b = buffer.borrow_with(fonts);
            b.set_wrap(Wrap::None);
            if max_px.is_some() {
                b.set_ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)));
            }
            b.set_size(max_px, None);
            b.set_text(text, &attrs, Shaping::Advanced, None);
            b.shape_until_scroll(false);
            let width = buffer
                .layout_runs()
                .map(|run| run.line_w)
                .fold(0.0, f32::max);
            CachedLine {
                buffer,
                width,
                used: generation,
            }
        });
        line.used = generation;
        line
    }

    /// Width of a single line of text in logical pixels.
    /// How many glyphs `text` takes in `font`, or `None` while no font at
    /// hand has one of its characters. An emoji made of several characters
    /// is one glyph in a font that knows it, and its parts in a row in one
    /// that does not; so a chooser can leave out what would not look right.
    pub fn glyph_count(&mut self, text: &str, font: FontSpec) -> Option<usize> {
        let line = self.line(text, font, None, 1.0);
        let mut count = 0;
        for run in line.buffer.layout_runs() {
            if run.glyphs.iter().any(|g| g.glyph_id == 0) {
                return None;
            }
            count += run.glyphs.len();
        }
        Some(count)
    }

    pub fn measure(&mut self, text: &str, font: FontSpec) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        self.line(text, font, None, 1.0).width
    }

    /// Caret stops of a line: pairs of byte offset and x position in logical
    /// pixels, sorted by offset, including the start and the end of the text.
    pub fn caret_stops(&mut self, text: &str, font: FontSpec, scale: f32) -> Vec<(usize, f32)> {
        let mut stops = vec![(0usize, 0.0f32)];
        if text.is_empty() {
            return stops;
        }
        let line = self.line(text, font, None, scale);
        for run in line.buffer.layout_runs() {
            for g in run.glyphs {
                stops.push((g.start, g.x / scale));
                stops.push((g.end, (g.x + g.w) / scale));
            }
        }
        stops.push((text.len(), line.width / scale));
        stops.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        stops.dedup_by_key(|s| s.0);
        stops
    }

    /// X position (logical) of the caret before byte `index`.
    pub fn caret_x(&mut self, text: &str, font: FontSpec, index: usize, scale: f32) -> f32 {
        caret_x_in(&self.caret_stops(text, font, scale), index)
    }

    /// Byte offset of the caret stop closest to `x` (logical).
    pub fn hit(&mut self, text: &str, font: FontSpec, x: f32, scale: f32) -> usize {
        hit_in(&self.caret_stops(text, font, scale), x)
    }

    /// Draw one line of text. The line box is `font.line_height()` high.
    /// Text wider than `max_width` (logical) is shortened with an ellipsis.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        pixmap: &mut Pixmap,
        target: TextTarget,
        text: &str,
        max_width: Option<f32>,
        font: FontSpec,
        color: Rgba,
        scale: f32,
    ) {
        if text.is_empty() || color.a == 0 {
            return;
        }
        let clip = target.clip.intersect(&IRect::new(
            0,
            0,
            pixmap.width() as i32,
            pixmap.height() as i32,
        ));
        if clip.is_empty() {
            return;
        }
        let generation = self.generation;
        self.line(text, font, max_width, scale);
        // Borrow the cached buffer and the glyph cache side by side.
        let Self {
            fonts,
            cache,
            lines,
            ..
        } = self;
        let key = LineKey {
            text: text.to_owned(),
            mono: font.mono,
            weight: font.weight,
            size_bits: font.size.to_bits(),
            scale_bits: scale.to_bits(),
            max_width: max_width.map_or(u32::MAX, |w| (w * scale).max(1.0).round() as u32),
        };
        let Some(line) = lines.get(&key) else {
            return;
        };
        debug_assert_eq!(line.used, generation);
        let stride = pixmap.width() as usize;
        let data = pixmap.data_mut();
        for run in line.buffer.layout_runs() {
            for glyph in run.glyphs {
                let physical = glyph.physical((target.x as f32, target.y as f32 + run.line_y), 1.0);
                let Some(image) = cache.get_image(fonts, physical.cache_key) else {
                    continue;
                };
                let gx = physical.x + image.placement.left;
                let gy = physical.y - image.placement.top;
                let gw = image.placement.width as i32;
                let gh = image.placement.height as i32;
                let area = IRect::new(gx, gy, gw, gh).intersect(&clip);
                if area.is_empty() {
                    continue;
                }
                for py in area.y..area.bottom() {
                    for px in area.x..area.right() {
                        let src = ((py - gy) * gw + (px - gx)) as usize;
                        let dst = (py as usize * stride + px as usize) * 4;
                        let (rgba, coverage) = match image.content {
                            SwashContent::Mask => {
                                (color, image.data.get(src).copied().unwrap_or(0))
                            }
                            SwashContent::Color => {
                                let Some(p) = image.data.get(src * 4..src * 4 + 4) else {
                                    continue;
                                };
                                (
                                    Rgba {
                                        r: p[0],
                                        g: p[1],
                                        b: p[2],
                                        a: 255,
                                    },
                                    p[3],
                                )
                            }
                            SwashContent::SubpixelMask => {
                                let Some(p) = image.data.get(src * 4..src * 4 + 4) else {
                                    continue;
                                };
                                let avg = (u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3;
                                (color, avg as u8)
                            }
                        };
                        if let Some(px) = data.get_mut(dst..dst + 4) {
                            blend(px, rgba, coverage);
                        }
                    }
                }
            }
        }
    }

    /// Draw one line of text into a pixmap that covers the whole surface.
    /// `x` and `y` are the top-left corner of the line box in logical pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_line(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        x: f32,
        y: f32,
        max_width: f32,
        font: FontSpec,
        color: Rgba,
        scale: f32,
    ) {
        let ox = (x * scale).round() as i32;
        let oy = (y * scale).round() as i32;
        let right = ((x + max_width) * scale).round() as i32;
        let clip = IRect::new(ox.min(0), 0, right - ox.min(0), pixmap.height() as i32);
        let target = TextTarget { x: ox, y: oy, clip };
        self.draw(
            pixmap,
            target,
            text,
            Some(max_width.max(1.0)),
            font,
            color,
            scale,
        );
    }
}

/// Source-over blend of `color` with extra `coverage` onto premultiplied RGBA8.
fn blend(dst: &mut [u8], color: Rgba, coverage: u8) {
    let sa = u32::from(color.a) * u32::from(coverage) / 255;
    if sa == 0 {
        return;
    }
    let inv = 255 - sa;
    let channel = |s: u8, d: u8| ((u32::from(s) * sa + u32::from(d) * inv + 127) / 255) as u8;
    dst[0] = channel(color.r, dst[0]);
    dst[1] = channel(color.g, dst[1]);
    dst[2] = channel(color.b, dst[2]);
    dst[3] = ((sa * 255 + u32::from(dst[3]) * inv + 127) / 255) as u8;
}

/// X of the caret before byte `index` given sorted caret stops.
pub fn caret_x_in(stops: &[(usize, f32)], index: usize) -> f32 {
    match stops.binary_search_by_key(&index, |s| s.0) {
        Ok(i) => stops[i].1,
        Err(i) => stops.get(i.saturating_sub(1)).map_or(0.0, |s| s.1),
    }
}

/// Byte offset of the stop closest to `x`.
pub fn hit_in(stops: &[(usize, f32)], x: f32) -> usize {
    stops
        .iter()
        .min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs()))
        .map_or(0, |s| s.0)
}

/// A label with an optional mnemonic, written as `"&Datei"`; `"&&"` is a
/// literal ampersand.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Mnemonic {
    pub text: String,
    /// Lowercase mnemonic character and its byte range in `text`.
    pub key: Option<(char, usize, usize)>,
}

impl Mnemonic {
    pub fn parse(source: &str) -> Self {
        let mut text = String::with_capacity(source.len());
        let mut key = None;
        let mut chars = source.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '&' {
                match chars.next() {
                    Some('&') => text.push('&'),
                    Some(next) => {
                        if key.is_none() {
                            let start = text.len();
                            text.push(next);
                            let lower = next.to_lowercase().next().unwrap_or(next);
                            key = Some((lower, start, text.len()));
                        } else {
                            text.push(next);
                        }
                    }
                    None => {}
                }
            } else {
                text.push(c);
            }
        }
        Self { text, key }
    }

    pub fn char(&self) -> Option<char> {
        self.key.map(|k| k.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::colors;

    #[test]
    fn characters_the_own_fonts_lack_come_from_the_system() {
        let mut text = TextRenderer::new();
        text.measure("Größe – „Öffnen“ …", FontSpec::ui(13.0));
        assert!(!text.system, "German needs only the own fonts");
        text.measure("Привет 日本語 ⭐", FontSpec::ui(13.0));
        assert!(text.system);
        // The own font stays the first choice.
        let line = text.line("Aб", FontSpec::ui(13.0), None, 1.0);
        let ids: Vec<_> = line
            .buffer
            .layout_runs()
            .flat_map(|r| r.glyphs.iter().map(|g| g.font_id).collect::<Vec<_>>())
            .collect();
        let family = text
            .fonts
            .db()
            .face(ids[0])
            .map(|f| f.families[0].0.clone());
        assert_eq!(family.as_deref(), Some(UI_FAMILY));
    }

    /// Family of the font each glyph of `sample` is drawn with.
    fn families(text: &mut TextRenderer, sample: &str, font: FontSpec) -> Vec<String> {
        let ids: Vec<_> = text
            .line(sample, font, None, 1.0)
            .buffer
            .layout_runs()
            .flat_map(|r| {
                r.glyphs
                    .iter()
                    .map(|g| (g.font_id, g.glyph_id))
                    .collect::<Vec<_>>()
            })
            .collect();
        ids.into_iter()
            .map(|(id, glyph)| {
                assert_ne!(glyph, 0, "no glyph in {sample:?}");
                text.fonts
                    .db()
                    .face(id)
                    .map(|f| f.families[0].0.clone())
                    .unwrap_or_default()
            })
            .collect()
    }

    #[test]
    fn other_scripts_come_from_moritz_groove() {
        let mut text = TextRenderer::new();
        // Japanese, Chinese, Korean, Arabic, Hebrew, Thai, Devanagari,
        // Georgian and Armenian, in every weight the interface asks for.
        for sample in [
            "日本語",
            "中文",
            "한국어",
            "العربية",
            "עברית",
            "ไทย",
            "हिन्दी",
            "ქართული",
            "Հայերեն",
        ] {
            for font in [
                FontSpec::ui(13.0),
                FontSpec::ui_semibold(13.0),
                FontSpec {
                    mono: false,
                    weight: 700,
                    size: 13.0,
                },
                FontSpec {
                    mono: true,
                    weight: 400,
                    size: 13.0,
                },
                FontSpec::display(20.0, true),
                FontSpec::serif(14.0, false, false),
            ] {
                let used = families(&mut text, sample, font);
                assert!(
                    used.iter().all(|f| f == FALLBACK_FAMILY),
                    "{sample:?} with {font:?} is drawn with {used:?}"
                );
            }
        }
        // What the own fonts have stays theirs.
        assert_eq!(
            families(&mut text, "Größe", FontSpec::ui(13.0))[0],
            UI_FAMILY
        );
        assert!(text.has_family(FALLBACK_FAMILY));
    }

    #[test]
    fn embedded_families_are_present() {
        let text = TextRenderer::new();
        assert!(text.has_family(SERIF_FAMILY));
        assert_eq!(
            text.fonts.db().family_name(&fontdb::Family::Serif),
            SERIF_FAMILY
        );
        for bold in [false, true] {
            for italic in [false, true] {
                let spec = FontSpec::serif(14., bold, italic);
                assert!(spec.is_serif() && !spec.is_display());
            }
        }
        assert!(text.has_family(UI_FAMILY));
        assert!(text.has_family(MONO_FAMILY));
        assert!(text.has_family(DISPLAY_FAMILY));
        assert!(FontSpec::display(16.0, true).is_display());
        assert!(!FontSpec::ui_semibold(13.0).is_display());
    }

    #[test]
    fn longer_text_is_wider() {
        let mut text = TextRenderer::new();
        let short = text.measure("foot", FontSpec::ui(13.0));
        let long = text.measure("foot ~/claude-work", FontSpec::ui(13.0));
        assert!(short > 10.0);
        assert!(long > short);
        assert_eq!(text.measure("", FontSpec::ui(13.0)), 0.0);
    }

    #[test]
    fn drawing_touches_pixels_inside_the_box_only() {
        let mut text = TextRenderer::new();
        let Some(mut pixmap) = Pixmap::new(200, 30) else {
            panic!("pixmap");
        };
        text.draw_line(
            &mut pixmap,
            "Ein sehr langer Fenstertitel, der nicht passt",
            10.0,
            5.0,
            80.0,
            FontSpec::ui_semibold(13.0),
            colors::INK,
            1.0,
        );
        let mut inked = 0;
        for y in 0..30 {
            for x in 0..200 {
                let a = pixmap.pixel(x, y).map(|p| p.alpha()).unwrap_or(0);
                if a > 0 {
                    inked += 1;
                    assert!((10..90).contains(&x), "pixel outside box at {x}");
                }
            }
        }
        assert!(inked > 50);
    }

    #[test]
    fn clip_rect_is_respected() {
        let mut text = TextRenderer::new();
        let Some(mut pixmap) = Pixmap::new(100, 20) else {
            panic!("pixmap");
        };
        let target = TextTarget {
            x: 0,
            y: 0,
            clip: IRect::new(0, 0, 20, 20),
        };
        text.draw(
            &mut pixmap,
            target,
            "Hallo Welt",
            None,
            FontSpec::ui(13.0),
            colors::INK,
            1.0,
        );
        for y in 0..20 {
            for x in 20..100 {
                assert_eq!(pixmap.pixel(x, y).map(|p| p.alpha()), Some(0));
            }
        }
    }

    #[test]
    fn caret_stops_are_monotonic_and_hit_back() {
        let mut text = TextRenderer::new();
        let s = "Grüße";
        let stops = text.caret_stops(s, FontSpec::ui(13.0), 1.0);
        assert_eq!(stops.first(), Some(&(0, 0.0)));
        assert_eq!(stops.last().map(|s| s.0), Some(s.len()));
        for pair in stops.windows(2) {
            assert!(pair[0].0 < pair[1].0);
            assert!(pair[0].1 <= pair[1].1);
        }
        for (index, x) in &stops {
            assert!(s.is_char_boundary(*index));
            assert_eq!(text.hit(s, FontSpec::ui(13.0), *x + 0.1, 1.0), *index);
        }
        assert_eq!(text.hit(s, FontSpec::ui(13.0), -50.0, 1.0), 0);
        assert_eq!(text.hit(s, FontSpec::ui(13.0), 5000.0, 1.0), s.len());
    }

    #[test]
    fn caret_x_between_stops_uses_previous() {
        let stops = [(0, 0.0), (2, 10.0), (3, 15.0)];
        assert_eq!(caret_x_in(&stops, 1), 0.0);
        assert_eq!(caret_x_in(&stops, 2), 10.0);
        assert_eq!(caret_x_in(&stops, 9), 15.0);
    }

    #[test]
    fn mnemonics_parse() {
        let m = Mnemonic::parse("&Datei");
        assert_eq!(m.text, "Datei");
        assert_eq!(m.key, Some(('d', 0, 1)));
        let m = Mnemonic::parse("Ö&ffnen && Speichern");
        assert_eq!(m.text, "Öffnen & Speichern");
        assert_eq!(m.key, Some(('f', 2, 3)));
        let m = Mnemonic::parse("Kein Kürzel&");
        assert_eq!(m.text, "Kein Kürzel");
        assert_eq!(m.key, None);
        let m = Mnemonic::parse("&Über");
        assert_eq!(m.key, Some(('ü', 0, 2)));
    }

    #[test]
    fn glyphs_are_counted_and_a_missing_one_is_told() {
        let mut text = TextRenderer::new();
        assert_eq!(text.glyph_count("abc", FontSpec::ui(14.0)), Some(3));
        assert_eq!(text.glyph_count("", FontSpec::ui(14.0)), Some(0));
        // A private-use character has a glyph in no font.
        assert_eq!(text.glyph_count("a\u{F8FF}", FontSpec::ui(14.0)), None);
    }

    #[test]
    fn line_cache_is_bounded() {
        let mut text = TextRenderer::new();
        for i in 0..(LINE_CACHE_LIMIT + 100) {
            text.measure(&format!("Zeile {i}"), FontSpec::ui(13.0));
        }
        for _ in 0..4 {
            text.next_frame();
        }
        assert!(text.lines.is_empty());
    }
}
