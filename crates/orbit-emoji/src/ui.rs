// SPDX-License-Identifier: LicenseRef-MOL-1.0
//! The chooser over the desktop: a field to search in, a row of tabs for
//! the groups, the signs of one group or of a search, and a foot that
//! names the sign under the pointer.
//!
//! Typing searches. Arrows move, Enter takes the sign, Shift+Enter keeps
//! the chooser open and collects, Ctrl+C copies instead of typing, Tab
//! goes through the groups, Escape or a click beside the chooser leaves.

use orbit_emoji::search::Index;
use orbit_emoji::state::State;
use orbit_emoji::table::{self, Sign, GROUPS, TONE_COUNT};
use orbit_i18n::{tr, tr_text, Language};
use orbit_kit::app::Cx;
use orbit_kit::event::{Keysym, MouseButton, ScrollDelta};
use orbit_kit::geom::{Point, Rect, Size};
use orbit_kit::painter::{Align, Fill, Painter};
use orbit_kit::speech::Speech;
use orbit_kit::text::FontSpec;
use orbit_kit::theme::Rgba;
use orbit_kit::widget::{ActionKind, PaintCx, Response, Widget, WidgetEvent};
use orbit_shell::ui::common::popup_surface;

/// Signs in a row.
const COLUMNS: usize = 11;
/// Rows shown at once.
const ROWS: usize = 7;
const CELL: f32 = 42.0;
const PAD: f32 = 14.0;
const SEARCH: f32 = 34.0;
const TABS: f32 = 34.0;
const TITLE: f32 = 26.0;
const FOOT: f32 = 56.0;
const WIDTH: f32 = COLUMNS as f32 * CELL + 2.0 * PAD;
const HEIGHT: f32 = 12.0 + SEARCH + 8.0 + TABS + TITLE + ROWS as f32 * CELL + 8.0 + FOOT + 8.0;
/// An emoji in a cell, and a special character in one.
const EMOJI: FontSpec = FontSpec::emoji(26.0);
const SIGN: FontSpec = FontSpec::ui(22.0);
/// The dots to choose the skin tone with.
const TONE: f32 = 16.0;
/// The yellow of the font and the five tones of Unicode.
const TONE_COLOURS: [Rgba; TONE_COUNT as usize] = [
    Rgba::rgb(0xFF, 0xCC, 0x32),
    Rgba::rgb(0xF7, 0xDE, 0xCE),
    Rgba::rgb(0xF3, 0xD2, 0xA2),
    Rgba::rgb(0xD5, 0xAB, 0x88),
    Rgba::rgb(0xAF, 0x7E, 0x57),
    Rgba::rgb(0x7C, 0x53, 0x3E),
];
/// Signs a search shows at most.
const FOUND: usize = 220;
/// The tab of the signs used last comes before those of the groups.
const TAB_COUNT: usize = GROUPS.len() + 1;
const RECENT_ICON: &str = "\u{1F552}";

/// What the chooser asks its program to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wish {
    Leave,
    /// Type what was chosen.
    Take,
    /// It was copied; nothing is typed.
    Copy,
}

impl Wish {
    fn command(self) -> String {
        match self {
            Wish::Leave => "leave",
            Wish::Take => "take",
            Wish::Copy => "copy",
        }
        .to_owned()
    }

    pub fn of(command: &str) -> Option<Self> {
        [Wish::Leave, Wish::Take, Wish::Copy]
            .into_iter()
            .find(|w| w.command() == command)
    }
}

/// What the user chose.
pub struct Taken {
    /// The text to type, skin tones in place.
    pub text: String,
    /// The signs in it as the table names them, for the list of the last.
    pub signs: Vec<&'static str>,
    pub tone: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Recent,
    Group(usize),
}

impl Tab {
    fn number(self) -> usize {
        match self {
            Tab::Recent => 0,
            Tab::Group(g) => g + 1,
        }
    }

    fn of(number: usize) -> Self {
        match number.min(TAB_COUNT - 1) {
            0 => Tab::Recent,
            n => Tab::Group(n - 1),
        }
    }
}

/// What lies under the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spot {
    Beside,
    Panel,
    Tab(usize),
    /// A place in the list of shown signs.
    Cell(usize),
    Tone(u8),
}

/// Whether a font draws a sign as one picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drawn {
    Unknown,
    Yes,
    No,
}

pub struct Picker {
    signs: &'static [Sign],
    language: Language,
    index: Index,
    recent: Vec<usize>,
    tone: u8,
    query: String,
    tab: Tab,
    /// The signs in the cells, as places in the table.
    shown: Vec<usize>,
    chosen: usize,
    /// Pixels the cells are moved up.
    scroll: f32,
    hover: Spot,
    /// Signs taken with Shift, to be typed with the last one.
    collected: Vec<usize>,
    drawn: Vec<Drawn>,
    /// The cells are those of the state before the fonts were asked.
    stale: bool,
}

impl Picker {
    pub fn new(state: &State) -> Self {
        let signs = table::all();
        let language = orbit_i18n::language();
        let recent: Vec<usize> = state.recent.iter().filter_map(|s| table::find(s)).collect();
        Self {
            signs,
            language,
            index: Index::new(signs, language),
            tab: if recent.is_empty() {
                Tab::Group(0)
            } else {
                Tab::Recent
            },
            recent,
            tone: state.tone.min(TONE_COUNT - 1),
            query: String::new(),
            shown: Vec::new(),
            chosen: 0,
            scroll: 0.0,
            hover: Spot::Beside,
            collected: Vec::new(),
            drawn: vec![Drawn::Unknown; signs.len()],
            stale: true,
        }
    }

    /// What is to be typed or was copied, and what to remember.
    pub fn taken(&self) -> Taken {
        let signs: Vec<&Sign> = self
            .collected
            .iter()
            .chain(self.shown.get(self.chosen))
            .filter_map(|i| self.signs.get(*i))
            .collect();
        Taken {
            text: signs.iter().map(|s| s.with_tone(self.tone)).collect(),
            signs: signs.iter().map(|s| s.text).collect(),
            tone: self.tone,
        }
    }

    fn font(sign: &Sign) -> FontSpec {
        if sign.is_emoji() {
            EMOJI
        } else {
            SIGN
        }
    }

    /// Whether the fonts at hand draw sign `i` as it is meant: an emoji as
    /// one picture, a character at all.
    fn draws(&mut self, cx: &mut Cx<'_>, i: usize) -> bool {
        let Some(sign) = self.signs.get(i) else {
            return false;
        };
        if self.drawn[i] == Drawn::Unknown {
            let glyphs = cx.resources().text.glyph_count(sign.text, Self::font(sign));
            let fine = match glyphs {
                Some(1) => true,
                Some(_) => !sign.is_emoji(),
                None => false,
            };
            self.drawn[i] = if fine { Drawn::Yes } else { Drawn::No };
        }
        self.drawn[i] == Drawn::Yes
    }

    /// Fill the cells for the search or the tab.
    fn show(&mut self, cx: &mut Cx<'_>) {
        let wanted: Vec<usize> = if !self.query.trim().is_empty() {
            self.index.find(self.signs, &self.query)
        } else {
            match self.tab {
                Tab::Recent => self.recent.clone(),
                Tab::Group(g) => (0..self.signs.len())
                    .filter(|i| usize::from(self.signs[*i].group) == g)
                    .collect(),
            }
        };
        let mut shown = Vec::new();
        for i in wanted {
            if shown.len() >= FOUND && !self.query.is_empty() {
                break;
            }
            if self.draws(cx, i) {
                shown.push(i);
            }
        }
        self.shown = shown;
        self.chosen = 0;
        self.scroll = 0.0;
        self.stale = false;
        cx.request_paint();
    }

    fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    // --- where things are ----------------------------------------------

    fn panel(area: Rect) -> Rect {
        let w = WIDTH.min(area.w - 16.0);
        let h = HEIGHT.min(area.h - 16.0);
        Rect::new(
            (area.x + (area.w - w) / 2.0).round(),
            (area.y + (area.h - h) / 2.0).round(),
            w,
            h,
        )
    }

    fn search_rect(panel: Rect) -> Rect {
        Rect::new(panel.x + PAD, panel.y + 12.0, panel.w - 2.0 * PAD, SEARCH)
    }

    fn tab_rect(panel: Rect, tab: usize) -> Rect {
        let top = panel.y + 12.0 + SEARCH + 8.0;
        let width = (panel.w - 2.0 * PAD) / TAB_COUNT as f32;
        Rect::new(
            (panel.x + PAD + tab as f32 * width).round(),
            top,
            width.floor(),
            TABS - 4.0,
        )
    }

    fn title_rect(panel: Rect) -> Rect {
        let top = panel.y + 12.0 + SEARCH + 8.0 + TABS;
        Rect::new(panel.x + PAD + 4.0, top, panel.w - 2.0 * PAD - 8.0, TITLE)
    }

    fn grid_rect(panel: Rect) -> Rect {
        let top = panel.y + 12.0 + SEARCH + 8.0 + TABS + TITLE;
        let foot = Self::foot_rect(panel);
        Rect::new(panel.x + PAD, top, panel.w - 2.0 * PAD, foot.y - 8.0 - top)
    }

    fn foot_rect(panel: Rect) -> Rect {
        Rect::new(
            panel.x + PAD,
            panel.bottom() - 8.0 - FOOT,
            panel.w - 2.0 * PAD,
            FOOT,
        )
    }

    fn tone_rect(panel: Rect, tone: u8) -> Rect {
        let foot = Self::foot_rect(panel);
        let step = TONE + 6.0;
        let left = foot.right() - f32::from(TONE_COUNT) * step + 6.0;
        Rect::new(left + f32::from(tone) * step, foot.y + 11.0, TONE, TONE)
    }

    /// Where cell `n` of the shown signs is, scrolled.
    fn cell_rect(&self, panel: Rect, n: usize) -> Rect {
        let grid = Self::grid_rect(panel);
        Rect::new(
            grid.x + (n % COLUMNS) as f32 * CELL,
            grid.y + (n / COLUMNS) as f32 * CELL - self.scroll,
            CELL,
            CELL,
        )
    }

    fn scroll_limit(&self, panel: Rect) -> f32 {
        let rows = self.shown.len().div_ceil(COLUMNS);
        (rows as f32 * CELL - Self::grid_rect(panel).h).max(0.0)
    }

    fn spot(&self, area: Rect, at: Point) -> Spot {
        let panel = Self::panel(area);
        if !panel.contains(at) {
            return Spot::Beside;
        }
        for tab in 0..TAB_COUNT {
            if Self::tab_rect(panel, tab).inflate(2.0).contains(at) {
                return Spot::Tab(tab);
            }
        }
        for tone in 0..TONE_COUNT {
            if Self::tone_rect(panel, tone).inflate(3.0).contains(at) {
                return Spot::Tone(tone);
            }
        }
        let grid = Self::grid_rect(panel);
        if grid.contains(at) {
            let column = ((at.x - grid.x) / CELL) as usize;
            let row = ((at.y - grid.y + self.scroll) / CELL) as usize;
            let n = row * COLUMNS + column;
            if column < COLUMNS && n < self.shown.len() {
                return Spot::Cell(n);
            }
        }
        Spot::Panel
    }

    // --- what the user does --------------------------------------------

    fn choose(&mut self, cx: &mut Cx<'_>, n: usize) {
        if self.shown.is_empty() {
            return;
        }
        self.chosen = n.min(self.shown.len() - 1);
        // Keep the chosen cell in sight.
        let panel = Self::panel(cx.rect());
        let grid = Self::grid_rect(panel);
        let top = (self.chosen / COLUMNS) as f32 * CELL;
        if top < self.scroll {
            self.scroll = top;
        } else if top + CELL > self.scroll + grid.h {
            self.scroll = top + CELL - grid.h;
        }
        cx.request_paint();
    }

    fn step(&mut self, cx: &mut Cx<'_>, by: isize) {
        let to = self.chosen as isize + by;
        // A step down from the last whole row lands on the last sign.
        let last = self.shown.len().saturating_sub(1) as isize;
        if to < 0 || (to > last && self.chosen / COLUMNS == last as usize / COLUMNS) {
            return;
        }
        self.choose(cx, to.clamp(0, last) as usize);
    }

    fn scroll_by(&mut self, cx: &mut Cx<'_>, pixels: f32) {
        let limit = self.scroll_limit(Self::panel(cx.rect()));
        let to = (self.scroll + pixels).clamp(0.0, limit);
        if to != self.scroll {
            self.scroll = to;
            // The pointer stays; another cell comes under it.
            if let Some(at) = cx.pointer() {
                self.hover = self.spot(cx.rect(), at);
            }
            cx.request_paint();
        }
    }

    fn open_tab(&mut self, cx: &mut Cx<'_>, tab: usize) {
        self.tab = Tab::of(tab);
        self.query.clear();
        self.show(cx);
    }

    fn set_query(&mut self, cx: &mut Cx<'_>, query: String) {
        if query != self.query {
            self.query = query;
            self.show(cx);
        }
    }

    fn set_tone(&mut self, cx: &mut Cx<'_>, tone: u8) {
        self.tone = tone % TONE_COUNT;
        cx.request_paint();
    }

    /// Take cell `n`: for typing, or with `more` into the collection.
    fn take(&mut self, cx: &mut Cx<'_>, n: usize, more: bool) {
        if n < self.shown.len() {
            self.chosen = n;
        }
        if more {
            if let Some(i) = self.shown.get(self.chosen) {
                self.collected.push(*i);
                cx.request_paint();
            }
        } else if !self.shown.is_empty() || !self.collected.is_empty() {
            cx.emit(ActionKind::Menu(Wish::Take.command()));
        }
    }

    fn copy(&mut self, cx: &mut Cx<'_>) {
        let text = self.taken().text;
        if !text.is_empty() {
            cx.set_clipboard(text);
            cx.emit(ActionKind::Menu(Wish::Copy.command()));
        }
    }

    /// The sign the foot tells about: under the pointer, else the chosen.
    fn told(&self) -> Option<&Sign> {
        let n = match self.hover {
            Spot::Cell(n) => n,
            _ => self.chosen,
        };
        self.shown.get(n).and_then(|i| self.signs.get(*i))
    }

    fn title(&self) -> String {
        if self.searching() {
            return match self.shown.len() {
                0 => tr("Nichts gefunden").to_owned(),
                n => orbit_i18n::trn!("Ein Treffer", "{n} Treffer", n),
            };
        }
        match self.tab {
            Tab::Recent => tr("Zuletzt benutzt").to_owned(),
            Tab::Group(g) => GROUPS
                .get(g)
                .map(|g| tr_text(g.name).to_owned())
                .unwrap_or_default(),
        }
    }

    /// What stands in the cells' place when there are none.
    fn nothing(&self) -> &'static str {
        if self.searching() {
            return tr("Kein Emoji und kein Zeichen heißt so.");
        }
        match self.tab {
            Tab::Recent => tr("Was eingefügt wurde, steht beim nächsten Mal hier."),
            Tab::Group(g) if GROUPS.get(g).is_some_and(|g| g.emoji) => {
                tr("Die Schrift für Emoji fehlt (Paket fonts-noto-color-emoji).")
            }
            Tab::Group(_) => tr("Keine Schrift auf diesem Rechner hat diese Zeichen."),
        }
    }

    fn paint_search(&self, p: &mut Painter<'_>, cx: &PaintCx, panel: Rect) {
        let theme = p.theme().clone();
        let pal = &theme.palette;
        let field = Self::search_rect(panel);
        p.sunken(field, 5.0, pal.field);
        let icon = Rect::new(field.x + 9.0, field.y + (field.h - 16.0) / 2.0, 16.0, 16.0);
        p.icon(icon, "edit-find", 0.75);
        let text = Rect::new(field.x + 34.0, field.y, field.w - 44.0, field.h);
        if self.query.is_empty() {
            p.text(
                text,
                tr("Emoji oder Zeichen suchen"),
                theme.fonts.ui,
                pal.text_dim,
                Align::Start,
            );
        } else {
            p.text(text, &self.query, theme.fonts.ui, pal.text, Align::Start);
        }
        if cx.caret_visible {
            let x = text.x + p.measure(&self.query, theme.fonts.ui).min(text.w) + 1.0;
            p.fill_rect(Rect::new(x, field.y + 8.0, 1.0, field.h - 16.0), pal.text);
        }
    }

    fn paint_tabs(&self, p: &mut Painter<'_>, panel: Rect) {
        let theme = p.theme().clone();
        let pal = &theme.palette;
        for tab in 0..TAB_COUNT {
            let r = Self::tab_rect(panel, tab);
            let open = !self.searching() && self.tab.number() == tab;
            if open {
                p.round_rect(r, 5.0, Fill::Solid(pal.white.with_alpha(28)));
                let line = Rect::new(r.x + 5.0, r.bottom() - 2.0, r.w - 10.0, 2.0);
                p.round_rect(line, 1.0, Fill::Solid(pal.pink));
            } else if self.hover == Spot::Tab(tab) {
                p.round_rect(r, 5.0, Fill::Solid(pal.white.with_alpha(14)));
            }
            let (icon, emoji) = match Tab::of(tab) {
                Tab::Recent => (RECENT_ICON, true),
                Tab::Group(g) => (GROUPS[g].icon, GROUPS[g].emoji),
            };
            let at = Rect::new(r.x, r.y, r.w, r.h - 2.0);
            if emoji {
                p.text(at, icon, FontSpec::emoji(17.0), pal.white, Align::Center);
            } else {
                let colour = if open { pal.text } else { pal.text_dim };
                p.text(at, icon, FontSpec::ui_semibold(15.0), colour, Align::Center);
            }
        }
    }

    fn paint_cells(&self, p: &mut Painter<'_>, panel: Rect) {
        let theme = p.theme().clone();
        let pal = &theme.palette;
        let grid = Self::grid_rect(panel);
        if self.shown.is_empty() {
            let at = Rect::new(grid.x, grid.y + CELL, grid.w, 2.0 * CELL);
            p.text(
                at,
                self.nothing(),
                theme.fonts.ui,
                pal.text_dim,
                Align::Center,
            );
            return;
        }
        p.push_clip(grid);
        let first = (self.scroll / CELL).floor() as usize * COLUMNS;
        let last = (first + (ROWS + 2) * COLUMNS).min(self.shown.len());
        for n in first..last {
            let cell = self.cell_rect(panel, n);
            let Some(sign) = self.signs.get(self.shown[n]) else {
                continue;
            };
            let mark = cell.inflate(-2.0);
            if n == self.chosen {
                p.round_rect(mark, 7.0, Fill::Solid(pal.pink_dark));
                p.round_rect(
                    mark.inflate(-1.0),
                    6.0,
                    Fill::Vertical(&[(0.0, pal.pink), (1.0, pal.pink_dark)]),
                );
            } else if self.hover == Spot::Cell(n) {
                p.round_rect(mark, 7.0, Fill::Solid(pal.white.with_alpha(26)));
            }
            let colour = if n == self.chosen {
                pal.white
            } else {
                pal.text
            };
            p.text(
                cell,
                &sign.with_tone(self.tone),
                Self::font(sign),
                colour,
                Align::Center,
            );
        }
        p.pop_clip();
        // How far down the cells are.
        let rows = self.shown.len().div_ceil(COLUMNS) as f32 * CELL;
        if rows > grid.h {
            let part = grid.h / rows;
            let at = self.scroll / rows;
            let bar = Rect::new(
                panel.right() - 8.0,
                grid.y + at * grid.h,
                3.0,
                part * grid.h,
            );
            p.round_rect(bar, 1.5, Fill::Solid(pal.white.with_alpha(70)));
        }
    }

    fn paint_foot(&self, p: &mut Painter<'_>, panel: Rect) {
        let theme = p.theme().clone();
        let pal = &theme.palette;
        let foot = Self::foot_rect(panel);
        p.etched_h(foot.x, foot.y, foot.w);
        let tones = Self::tone_rect(panel, 0).x - 10.0;
        let mut x = foot.x + 2.0;
        if let Some(sign) = self.told() {
            let big = Rect::new(x, foot.y + 8.0, 40.0, 40.0);
            let font = if sign.is_emoji() {
                FontSpec::emoji(30.0)
            } else {
                FontSpec::ui(26.0)
            };
            p.text(
                big,
                &sign.with_tone(self.tone),
                font,
                pal.text,
                Align::Center,
            );
            x += 48.0;
            let name = Rect::new(x, foot.y + 8.0, tones - x, 22.0);
            p.text(
                name,
                sign.name(self.language),
                theme.fonts.ui_bold,
                pal.text,
                Align::Start,
            );
        }
        let hint = Rect::new(x, foot.y + 30.0, foot.right() - x, 18.0);
        if self.collected.is_empty() {
            p.text(
                hint,
                tr("Eingabe fügt ein · mit Umschalt mehrere · Strg+C kopiert"),
                theme.fonts.small,
                pal.text_dim,
                Align::Start,
            );
        } else {
            // What was collected, drawn sign by sign in its own font.
            let label = tr("Gesammelt:");
            p.text(hint, label, theme.fonts.small, pal.text_dim, Align::Start);
            let mut at = hint.x + p.measure(label, theme.fonts.small) + 6.0;
            // The last ones matter most when the row is full.
            let fits = ((hint.right() - at) / 20.0).max(1.0) as usize;
            let from = self.collected.len().saturating_sub(fits);
            for i in &self.collected[from..] {
                let Some(sign) = self.signs.get(*i) else {
                    continue;
                };
                let font = if sign.is_emoji() {
                    FontSpec::emoji(15.0)
                } else {
                    FontSpec::ui(15.0)
                };
                let r = Rect::new(at, hint.y, 20.0, hint.h);
                p.text(r, &sign.with_tone(self.tone), font, pal.text, Align::Center);
                at += 20.0;
            }
        }
        for tone in 0..TONE_COUNT {
            let r = Self::tone_rect(panel, tone);
            if tone == self.tone {
                p.round_rect(r.inflate(3.0), TONE, Fill::Solid(pal.pink));
                p.round_rect(r.inflate(1.5), TONE, Fill::Solid(pal.ink));
            } else if self.hover == Spot::Tone(tone) {
                p.round_rect(r.inflate(2.0), TONE, Fill::Solid(pal.white.with_alpha(90)));
            }
            p.round_rect(r, TONE, Fill::Solid(TONE_COLOURS[usize::from(tone)]));
        }
    }
}

impl Widget for Picker {
    fn speech(&self) -> Option<Speech> {
        let name = self
            .told()
            .map(|s| s.name(self.language))
            .unwrap_or_default();
        Some(Speech::new("", tr("Emoji und Zeichen"), name))
    }

    fn measure(&mut self, _cx: &mut Cx<'_>, avail: Size) -> Size {
        avail
    }

    fn layout(&mut self, cx: &mut Cx<'_>, _rect: Rect) {
        // The fonts are at hand from here on.
        if self.stale {
            self.show(cx);
        }
    }

    fn paint(&mut self, p: &mut Painter<'_>, cx: &PaintCx) {
        let theme = p.theme().clone();
        let panel = Self::panel(cx.rect);
        popup_surface(p, panel);
        self.paint_search(p, cx, panel);
        self.paint_tabs(p, panel);
        p.text(
            Self::title_rect(panel),
            &self.title(),
            theme.fonts.small,
            theme.palette.text_dim,
            Align::Start,
        );
        self.paint_cells(p, panel);
        self.paint_foot(p, panel);
    }

    fn event(&mut self, cx: &mut Cx<'_>, event: WidgetEvent) -> Response {
        let area = cx.rect();
        match event {
            WidgetEvent::PointerMove(at) => {
                let spot = self.spot(area, at);
                if spot != self.hover {
                    self.hover = spot;
                    cx.request_paint();
                }
            }
            WidgetEvent::PointerLeave => {
                self.hover = Spot::Beside;
                cx.request_paint();
            }
            WidgetEvent::Press {
                pos, button, mods, ..
            } => match (self.spot(area, pos), button) {
                (Spot::Beside, _) => cx.emit(ActionKind::Menu(Wish::Leave.command())),
                (Spot::Tab(tab), MouseButton::Left) => self.open_tab(cx, tab),
                (Spot::Tone(tone), MouseButton::Left) => self.set_tone(cx, tone),
                (Spot::Cell(n), MouseButton::Left) => self.take(cx, n, mods.shift),
                // The other buttons copy, as the hint for the keyboard says.
                (Spot::Cell(n), _) => {
                    self.chosen = n;
                    self.copy(cx);
                }
                _ => {}
            },
            WidgetEvent::Scroll { delta, .. } => {
                let pixels = match delta {
                    ScrollDelta::Lines { y, .. } => y * CELL,
                    ScrollDelta::Pixels { y, .. } => y,
                };
                self.scroll_by(cx, pixels);
            }
            WidgetEvent::Key(k) if k.pressed => {
                // The foot follows the keyboard until the pointer moves.
                if matches!(self.hover, Spot::Cell(_)) {
                    self.hover = Spot::Panel;
                    cx.request_paint();
                }
                let columns = COLUMNS as isize;
                let page = columns * (ROWS as isize - 1);
                match k.keysym {
                    Keysym::LEFT => self.step(cx, -1),
                    Keysym::RIGHT => self.step(cx, 1),
                    Keysym::UP => self.step(cx, -columns),
                    Keysym::DOWN => self.step(cx, columns),
                    Keysym::PAGE_UP => self.choose(cx, self.chosen.saturating_sub(page as usize)),
                    Keysym::PAGE_DOWN => self.choose(cx, self.chosen + page as usize),
                    Keysym::HOME => self.choose(cx, 0),
                    Keysym::END => self.choose(cx, usize::MAX),
                    Keysym::RETURN | Keysym::KP_ENTER => self.take(cx, self.chosen, k.mods.shift),
                    // Out of a search, Tab goes back to where it began.
                    Keysym::TAB | Keysym::ISO_LEFT_TAB if self.searching() => {
                        self.open_tab(cx, self.tab.number())
                    }
                    Keysym::TAB | Keysym::ISO_LEFT_TAB => {
                        let back = k.mods.shift || k.keysym == Keysym::ISO_LEFT_TAB;
                        let step = if back { TAB_COUNT - 1 } else { 1 };
                        self.open_tab(cx, (self.tab.number() + step) % TAB_COUNT);
                    }
                    Keysym::ESCAPE if !self.query.is_empty() => self.set_query(cx, String::new()),
                    Keysym::ESCAPE => cx.emit(ActionKind::Menu(Wish::Leave.command())),
                    Keysym::BACKSPACE if self.query.is_empty() => {
                        if self.collected.pop().is_some() {
                            cx.request_paint();
                        }
                    }
                    Keysym::BACKSPACE => {
                        let mut query = self.query.clone();
                        if k.mods.ctrl {
                            query.clear();
                        } else {
                            query.pop();
                        }
                        self.set_query(cx, query);
                    }
                    Keysym::C if k.mods.ctrl => self.copy(cx),
                    Keysym::V if k.mods.ctrl => {
                        // A sign from elsewhere is looked up by itself.
                        if let Some(text) = cx.clipboard() {
                            let line: String = text
                                .lines()
                                .next()
                                .unwrap_or_default()
                                .chars()
                                .take(40)
                                .collect();
                            self.set_query(cx, format!("{}{line}", self.query));
                        }
                    }
                    _ if k.mods.ctrl || k.mods.alt || k.mods.logo => return Response::Ignored,
                    _ => match k.text.as_deref() {
                        Some(t) if !t.is_empty() && t.chars().all(|c| !c.is_control()) => {
                            self.set_query(cx, format!("{}{t}", self.query));
                        }
                        _ => return Response::Ignored,
                    },
                }
            }
            _ => return Response::Ignored,
        }
        Response::Handled
    }

    fn focusable(&self) -> bool {
        true
    }
}
