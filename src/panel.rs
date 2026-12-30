//! The panel that opens on Win+V: a search box, the list, and a preview that slides out beside it.
//! It exists only while it is open. Closing it gives all its memory back.

use crate::draw::*;
use crate::history::{Clip, Format, History, Kind};
use crate::search::{Corpus, Hit, Query, browse};
use crate::{image, time};
use std::collections::HashMap;
use std::io;
use std::ops::Range;
use std::thread::JoinHandle;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::DirectWrite::IDWriteTextLayout;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

pub const LIST_W: f32 = 360.0;
const PANE_W: f32 = 340.0;
pub const HEIGHT: f32 = 456.0;
const TOP: f32 = 52.0;
pub const SEARCH: Rect = rect(12.0, 12.0, 300.0, 32.0);
const TOGGLE: Rect = rect(316.0, 12.0, 32.0, 32.0);
/// Rows that fit in the panel at most. Loose matches only fill up to this many.
const ROOM: usize = 11;
/// The preview shows this much of a very long text.
const PANE_TEXT: usize = 20_000;

const SEARCH_ICON: char = '\u{E721}';
const PIN: char = '\u{E718}';
const PINNED: char = '\u{E840}';
const UNPIN: char = '\u{E77A}';
const TRASH: char = '\u{E74D}';
const CROSS: char = '\u{E711}';
const FILE: char = '\u{E8A5}';
const FILES: char = '\u{E8C8}';
const SHOW_PANE: char = '\u{E90D}';
const PAUSE: char = '\u{E769}';

/// Things in the panel that react to the mouse.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Spot {
    Row(usize),
    Pin(usize),
    Delete(usize),
    Toggle,
    Wipe,
    Paste,
    Plain,
    Resume,
    Choose,
    Bar,
}

/// What the app has to do after the panel handled some input.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Do {
    /// `stay` keeps the panel open afterwards.
    Paste { id: u32, plain: bool, stay: bool },
    Close,
    Resize,
    Wipe,
    Resume,
    ChooseFolder,
    Problem,
}

enum Shown {
    Text { layout: IDWriteTextLayout, height: f32 },
    Picture { bitmap: Option<ID2D1Bitmap>, sharp: bool },
}

pub struct Panel {
    pub canvas: Canvas,
    pub preview: bool,
    pub paused: bool,
    query: Query,
    typed: String,
    hits: Vec<Hit>,
    /// Top of each row, plus the bottom of the last.
    tops: Vec<i32>,
    pins: usize,
    selected: usize,
    scroll: f32,
    corpus: Option<Corpus>,
    loading: Option<JoinHandle<io::Result<Corpus>>>,
    thumbs: HashMap<u32, Option<ID2D1Bitmap>>,
    shown: Option<(u32, Shown)>,
    pane_scroll: f32,
    /// Where the mouse button went down. Letting go somewhere else does nothing.
    held: Option<Spot>,
    spots: Vec<(Rect, Spot)>,
    hot: Option<Spot>,
    mouse: (f32, f32),
    dragging: Option<f32>,
}

impl Panel {
    pub fn new(canvas: Canvas, history: Option<&History>, preview: bool, paused: bool) -> Panel {
        let mut panel = Panel {
            canvas,
            preview,
            paused,
            query: Query::default(),
            typed: String::new(),
            hits: Vec::new(),
            tops: Vec::new(),
            pins: 0,
            selected: 0,
            scroll: 0.0,
            corpus: None,
            loading: None,
            thumbs: HashMap::new(),
            shown: None,
            pane_scroll: 0.0,
            held: None,
            spots: Vec::new(),
            hot: None,
            mouse: (-1.0, -1.0),
            dragging: None,
        };
        if let Some(history) = history {
            // Read the text for searching while the panel is already on screen.
            let (log, clips) = (history.log_path(), history.clips().to_vec());
            panel.loading = Some(std::thread::spawn(move || Corpus::load(&log, &clips)));
            panel.find(history);
            panel.select_newest();
        }
        panel
    }

    pub const FULL_WIDTH: f32 = LIST_W + PANE_W;

    pub fn width(&self) -> f32 {
        if self.preview { Self::FULL_WIDTH } else { LIST_W }
    }

    /// The user typed something.
    pub fn search(&mut self, history: Option<&History>, typed: String) {
        let Some(history) = history else { return };
        if typed == self.typed {
            return;
        }
        self.query = Query::new(&typed);
        self.typed = typed;
        self.scroll = 0.0;
        // A text in the preview highlights what was typed before.
        if matches!(self.shown, Some((_, Shown::Text { .. }))) {
            self.shown = None;
        }
        self.find(history);
        self.select_newest();
    }

    /// The Clip that is selected. Ask before changing the History: the rows point into it.
    pub fn selected_id(&self, history: Option<&History>) -> Option<u32> {
        self.clip(history?).map(|c| c.id)
    }

    /// The History changed while the panel is open. Keeps the Clip with this id selected.
    pub fn refresh(&mut self, history: Option<&History>, id: Option<u32>) {
        self.corpus = None;
        self.loading = None;
        self.relist(history, id);
    }

    fn relist(&mut self, history: Option<&History>, id: Option<u32>) {
        self.shown = None;
        let Some(history) = history else { return };
        self.find(history);
        let same = self.hits.iter().position(|h| Some(history.clips()[h.clip as usize].id) == id);
        self.select(same.unwrap_or(self.selected));
    }

    fn find(&mut self, history: &History) {
        let clips = history.clips();
        self.hits = if self.query.no_text() {
            browse(clips, &self.query)
        } else {
            if self.corpus.is_none() {
                let loaded = self.loading.take().and_then(|thread| thread.join().ok());
                self.corpus = loaded.unwrap_or_else(|| Corpus::load(&history.log_path(), clips)).ok();
            }
            self.corpus.as_ref().map_or_else(Vec::new, |c| c.search(clips, &self.query, ROOM))
        };
        self.pins = if self.query.is_empty() {
            self.hits.iter().take_while(|h| clips[h.clip as usize].pinned).count()
        } else {
            0
        };
        if self.pins == self.hits.len() {
            self.pins = 0;
        }
        self.tops.clear();
        let mut y = 0;
        for (i, hit) in self.hits.iter().enumerate() {
            if i == self.pins && i > 0 {
                y += 9;
            }
            self.tops.push(y);
            y += row_height(&clips[hit.clip as usize]) + 2;
        }
        self.tops.push(y);
        self.spots.clear();
        self.hot = None;
    }

    /// Start on the newest copy, not on a pin, so Enter never pastes an old pin by accident.
    fn select_newest(&mut self) {
        self.select(self.pins);
    }

    fn select(&mut self, i: usize) {
        self.selected = i.min(self.hits.len().saturating_sub(1));
        self.pane_scroll = 0.0;
        if self.hits.is_empty() {
            self.scroll = 0.0;
            return;
        }
        let top = if self.selected == 0 { 0 } else { self.tops[self.selected] } as f32;
        let bottom = self.tops[self.selected + 1] as f32;
        self.scroll = self.scroll.clamp((bottom - self.list_height()).min(top), top);
        self.keep_in_range();
    }

    fn keep_in_range(&mut self) {
        let end = self.tops.last().map_or(0, |y| *y) as f32;
        self.scroll = self.scroll.min(end - self.list_height()).max(0.0);
    }

    fn list_height(&self) -> f32 {
        HEIGHT - TOP - if self.paused { 33.0 } else { 4.0 }
    }

    fn clip<'a>(&self, history: &'a History) -> Option<&'a Clip> {
        history.clips().get(self.hits.get(self.selected)?.clip as usize)
    }

    /// The picture the preview still has to load in full, and how large it may be.
    pub fn wanted_picture(&self, history: Option<&History>) -> Option<u32> {
        let clip = self.clip(history?)?;
        let sharp = matches!(&self.shown, Some((id, Shown::Picture { sharp: true, .. })) if *id == clip.id);
        (self.preview && clip.kind == Kind::Image && !sharp).then_some(clip.id)
    }

    pub const fn picture_space() -> (f32, f32) {
        (PANE_W - 24.0, HEIGHT - 100.0)
    }

    pub fn picture_ready(&mut self, id: u32, pixels: &Pixels) {
        if matches!(self.shown, Some((shown, _)) if shown == id) {
            let bitmap = self.canvas.bitmap(pixels).ok();
            self.shown = Some((id, Shown::Picture { bitmap, sharp: true }));
        }
    }

    pub fn key(&mut self, history: &mut Option<History>, key: VIRTUAL_KEY, ctrl: bool, shift: bool) -> Option<Option<Do>> {
        let nothing = Some(None);
        match key {
            VK_ESCAPE => return Some(Some(Do::Close)),
            VK_TAB => {
                self.preview = !self.preview;
                return Some(Some(Do::Resize));
            }
            _ => {}
        }
        let open = history.as_ref()?;
        let last = self.hits.len().saturating_sub(1);
        match key {
            VK_DOWN => self.select(self.selected + 1),
            VK_UP => self.select(self.selected.saturating_sub(1)),
            VK_NEXT => self.select(self.selected + 6),
            VK_PRIOR => self.select(self.selected.saturating_sub(6)),
            VK_HOME if ctrl => self.select(0),
            VK_END if ctrl => self.select(last),
            VK_RETURN => return Some(self.clip(open).map(|c| Do::Paste { id: c.id, plain: shift, stay: shift })),
            VK_P if ctrl => return Some(self.pin(history, self.selected)),
            VK_D if ctrl => return Some(self.delete(history, self.selected)),
            _ => return None,
        }
        nothing
    }

    fn pin(&mut self, history: &mut Option<History>, i: usize) -> Option<Do> {
        let open = history.as_mut()?;
        let clip = &open.clips()[self.hits.get(i)?.clip as usize];
        let (id, on) = (clip.id, !clip.pinned);
        if open.set_pinned(id, on).is_err() {
            return Some(Do::Problem);
        }
        // The texts and their order stay the same, so there is no need to read them again.
        self.relist(history.as_ref(), Some(id));
        None
    }

    fn delete(&mut self, history: &mut Option<History>, i: usize) -> Option<Do> {
        let open = history.as_mut()?;
        let id = open.clips()[self.hits.get(i)?.clip as usize].id;
        if open.delete(id).is_err() {
            return Some(Do::Problem);
        }
        // Stay on the row the user was on, even if another one was deleted.
        let keep = if i < self.selected { self.selected - 1 } else { self.selected };
        self.thumbs.remove(&id);
        self.refresh(None, None);
        self.find(open);
        self.select(keep);
        None
    }

    fn spot(&self, x: f32, y: f32) -> Option<Spot> {
        self.spots.iter().rev().find(|(r, _)| r.has(x, y)).map(|(_, spot)| *spot)
    }

    /// Returns whether anything looks different now.
    pub fn mouse_move(&mut self, x: f32, y: f32) -> bool {
        if (x, y) == self.mouse {
            return false;
        }
        self.mouse = (x, y);
        if let Some(grab) = self.dragging {
            let (bar, space) = self.bar();
            let end = self.tops.last().map_or(0, |v| *v) as f32;
            self.scroll = (y - grab - TOP) / (space - bar.h).max(1.0) * (end - self.list_height());
            self.keep_in_range();
            return true;
        }
        let hot = self.spot(x, y);
        let changed = hot != self.hot;
        self.hot = hot;
        // With the preview open, it follows the mouse.
        if let (true, Some(Spot::Row(i))) = (self.preview && changed, hot)
            && i != self.selected
        {
            self.selected = i;
            self.pane_scroll = 0.0;
        }
        changed
    }

    pub fn mouse_leave(&mut self) {
        self.hot = None;
        self.mouse = (-1.0, -1.0);
    }

    pub fn mouse_down(&mut self, x: f32, y: f32) -> bool {
        if self.spot(x, y) == Some(Spot::Bar) {
            let (bar, _) = self.bar();
            self.dragging = Some(if bar.has(bar.x, y) { y - bar.y } else { bar.h / 2.0 });
            self.mouse = (-1.0, -1.0);
            self.mouse_move(x, y);
        }
        self.held = self.spot(x, y);
        self.dragging.is_some()
    }

    pub fn mouse_up(&mut self, history: &mut Option<History>, x: f32, y: f32, shift: bool) -> Option<Do> {
        let held = self.held.take();
        if self.dragging.take().is_some() {
            return None;
        }
        let id = |i: usize| {
            let hit = self.hits.get(i)?;
            Some(history.as_ref()?.clips()[hit.clip as usize].id)
        };
        let spot = self.spot(x, y)?;
        if held != Some(spot) {
            return None;
        }
        match spot {
            Spot::Row(i) => id(i).map(|id| Do::Paste { id, plain: shift, stay: false }),
            Spot::Paste => id(self.selected).map(|id| Do::Paste { id, plain: false, stay: false }),
            Spot::Plain => id(self.selected).map(|id| Do::Paste { id, plain: true, stay: false }),
            Spot::Pin(i) => self.pin(history, i),
            Spot::Delete(i) => self.delete(history, i),
            Spot::Toggle => {
                self.preview = !self.preview;
                Some(Do::Resize)
            }
            Spot::Wipe => Some(Do::Wipe),
            Spot::Resume => Some(Do::Resume),
            Spot::Choose => Some(Do::ChooseFolder),
            Spot::Bar => None,
        }
    }

    /// `steps` is how far the wheel turned, up being positive.
    pub fn wheel(&mut self, x: f32, steps: f32) {
        let by = -steps * 96.0;
        if x < LIST_W {
            self.scroll += by;
            self.keep_in_range();
        } else if let Some((_, Shown::Text { height, .. })) = &self.shown {
            self.pane_scroll = (self.pane_scroll + by).min(height - Self::picture_space().1 + 14.0).max(0.0);
        }
        self.hot = None;
        self.mouse = (-1.0, -1.0);
    }

    /// The scrollbar handle, and how much room it moves in.
    fn bar(&self) -> (Rect, f32) {
        let (space, end) = (self.list_height(), self.tops.last().map_or(0, |y| *y) as f32);
        let h = (space * space / end.max(1.0)).max(28.0);
        let y = TOP + self.scroll / (end - space).max(1.0) * (space - h);
        (rect(LIST_W - 6.0, y, 3.0, h), space)
    }

    // ---- drawing

    pub fn paint(&mut self, history: Option<&History>, trouble: &str) -> bool {
        let mut spots = std::mem::take(&mut self.spots);
        spots.clear();
        self.prepare(history);
        let done = self.canvas.paint(|| self.draw(history, trouble, &mut spots));
        self.spots = spots;
        done.is_ok()
    }

    fn visible(&self) -> Range<usize> {
        let (from, to) = (self.scroll as i32, (self.scroll + self.list_height()) as i32);
        let rows = self.hits.len();
        let first = self.tops.partition_point(|y| *y <= from).saturating_sub(1);
        first.min(rows)..self.tops[..rows.min(self.tops.len())].partition_point(|y| *y < to)
    }

    /// Loads what the next picture needs.
    fn prepare(&mut self, history: Option<&History>) {
        let Some(history) = history else { return };
        for i in self.visible() {
            let clip = &history.clips()[self.hits[i].clip as usize];
            if clip.kind == Kind::Image && !self.thumbs.contains_key(&clip.id) {
                if self.thumbs.len() > 64 {
                    self.thumbs.clear();
                }
                let pixels = image::load(&history.thumb_path(clip.id), (512, 512));
                let bitmap = pixels.and_then(|p| self.canvas.bitmap(&p)).ok();
                self.thumbs.insert(clip.id, bitmap);
            }
        }
        if !self.preview {
            return;
        }
        let Some(clip) = self.clip(history) else {
            self.shown = None;
            return;
        };
        if matches!(self.shown, Some((id, _)) if id == clip.id) {
            return;
        }
        if clip.kind == Kind::Image {
            // The small version fills in until the full one is ready.
            let bitmap = match self.thumbs.get(&clip.id) {
                Some(thumb) => thumb.clone(),
                None => image::load(&history.thumb_path(clip.id), (512, 512)).and_then(|p| self.canvas.bitmap(&p)).ok(),
            };
            self.shown = Some((clip.id, Shown::Picture { bitmap, sharp: false }));
            return;
        }
        // For a match far down a long text, start a little before it.
        let at = self.hits[self.selected].at as usize;
        let from = if at > PANE_TEXT / 2 { at - 1000 } else { 0 };
        let mut text = history.text(clip, from, PANE_TEXT).unwrap_or_default();
        if from > 0 {
            text.insert(0, '…');
        }
        if from + PANE_TEXT < clip.text_len() {
            text.push('…');
        }
        let marks = self.query.marks(&text);
        let Ok(layout) = self.canvas.layout(&text, &marks, Font::Body, PANE_W - 32.0, 1e6, true) else { return };
        let height = measure(&layout).1;
        let space = Self::picture_space().1 - 14.0;
        if let Some(mark) = marks.first() {
            let y = line_of(&layout, &text, mark.start);
            if y > space - 40.0 {
                self.pane_scroll = (y - 60.0).min(height - space).max(0.0);
            }
        }
        self.shown = Some((clip.id, Shown::Text { layout, height }));
    }

    fn draw(&self, history: Option<&History>, trouble: &str, spots: &mut Vec<(Rect, Spot)>) {
        let (c, t) = (&self.canvas, &self.canvas.theme);
        c.round(SEARCH, 4.0, t.fill);
        c.outline(SEARCH, 4.0, t.stroke);
        c.clip(rect(SEARCH.x, SEARCH.y + 30.0, SEARCH.w, 2.0), || c.round(SEARCH, 4.0, t.accent));
        c.icon(SEARCH_ICON, Font::SmallIcon, t.soft, rect(SEARCH.x + 8.0, SEARCH.y, 20.0, 32.0));
        if !self.typed.is_empty() {
            let r = rect(SEARCH.x + SEARCH.w - 28.0, SEARCH.y + 4.0, 24.0, 24.0);
            self.icon_button(CROSS, r, Spot::Wipe, spots);
        }
        self.icon_button(SHOW_PANE, TOGGLE, Spot::Toggle, spots);
        if self.preview {
            c.outline(TOGGLE, 4.0, t.stroke);
        }

        let list = rect(0.0, TOP, LIST_W, self.list_height());
        match history {
            None => {
                let body = "Nothing new is being saved. If it's on a drive you unplugged, plug it back in and open this again.";
                let y = self.message("Your history can't be opened", &format!("{trouble}\n{body}"));
                let label = "Choose folder";
                let x = (LIST_W - c.width(label, Font::Body) - 24.0) / 2.0;
                let r = c.button(label, x, y + 16.0, true, self.hot == Some(Spot::Choose), false);
                spots.push((r, Spot::Choose));
            }
            Some(_) if self.hits.is_empty() && self.query.is_empty() => {
                self.message("Nothing here yet", "Copy some text, or press Win\u{2060}+\u{2060}Shift\u{2060}+\u{2060}S to take a screenshot.");
            }
            Some(_) if self.hits.is_empty() => {
                let typed = self.typed.trim();
                let short: String = typed.chars().take(24).collect();
                let dots = if short.len() < typed.len() { "…" } else { "" };
                let title = format!("No clips match “{short}{dots}”");
                self.message(&title, "Try fewer letters. To see only some clips,\ntype /image, /file, /text or /pinned.");
            }
            Some(history) => {
                c.clip(list, || {
                    for i in self.visible() {
                        self.row(history, i, spots);
                    }
                });
                if *self.tops.last().unwrap() as f32 > list.h {
                    let (bar, _) = self.bar();
                    let hot = self.dragging.is_some() || self.hot == Some(Spot::Bar);
                    let wide = if hot { rect(bar.x - 2.0, bar.y, 6.0, bar.h) } else { bar };
                    c.round(wide, wide.w / 2.0, t.faint);
                    spots.push((rect(LIST_W - 10.0, TOP, 10.0, list.h), Spot::Bar));
                }
            }
        }
        if self.paused {
            let y = HEIGHT - 33.0;
            c.fill(rect(0.0, y, LIST_W, 1.0), t.stroke);
            c.icon(PAUSE, Font::SmallIcon, t.soft, rect(12.0, y, 20.0, 33.0));
            c.text("Paused. New copies aren't saved.", Font::Small, t.soft, rect(38.0, y, 230.0, 33.0), Align::Left);
            let r = rect(LIST_W - 72.0, y + 4.0, 60.0, 25.0);
            if self.hot == Some(Spot::Resume) {
                c.round(r, 4.0, t.hover);
            }
            c.text("Resume", Font::SmallStrong, t.accent, r, Align::Center);
            spots.push((r, Spot::Resume));
        }
        if self.preview {
            self.pane(history, spots);
        }
    }

    fn icon_button(&self, icon: char, r: Rect, spot: Spot, spots: &mut Vec<(Rect, Spot)>) {
        let (c, t) = (&self.canvas, &self.canvas.theme);
        let hot = self.hot == Some(spot);
        if hot {
            c.round(r, 4.0, t.selected);
        }
        let font = if icon == SHOW_PANE { Font::Icon } else { Font::SmallIcon };
        c.icon(icon, font, if hot { t.text } else { t.soft }, r);
        spots.push((r, spot));
    }

    /// A centred title and explanation in place of the list. Returns where it ends.
    fn message(&self, title: &str, body: &str) -> f32 {
        let (c, t) = (&self.canvas, &self.canvas.theme);
        c.text(title, Font::Strong, t.text, rect(16.0, TOP + 32.0, LIST_W - 32.0, 20.0), Align::Center);
        let Ok(layout) = c.layout(body, &[], Font::Body, LIST_W - 64.0, 400.0, true) else { return TOP };
        use windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_CENTER;
        let _ = unsafe { layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER) };
        c.draw(&layout, 32.0, TOP + 56.0, t.soft);
        TOP + 56.0 + measure(&layout).1
    }

    fn row(&self, history: &History, i: usize, spots: &mut Vec<(Rect, Spot)>) {
        let (c, t) = (&self.canvas, &self.canvas.theme);
        let hit = self.hits[i];
        let clip = &history.clips()[hit.clip as usize];
        let r = rect(8.0, TOP + self.tops[i] as f32 - self.scroll.round(), LIST_W - 16.0, row_height(clip) as f32);
        if i == self.pins && i > 0 {
            c.fill(rect(16.0, r.y - 6.0, LIST_W - 32.0, 1.0), t.stroke);
        }
        let selected = i == self.selected;
        let hot = matches!(self.hot, Some(Spot::Row(n) | Spot::Pin(n) | Spot::Delete(n)) if n == i);
        if selected {
            c.round(r, 4.0, t.selected);
            c.round(rect(r.x, r.y + r.h / 2.0 - 8.0, 3.0, 16.0), 1.5, t.accent);
        } else if hot {
            c.round(r, 4.0, t.hover);
        }
        // Only the part inside the list reacts to the mouse.
        let top = r.y.max(TOP);
        let bottom = (r.y + r.h).min(TOP + self.list_height());
        spots.push((rect(r.x, top, r.w, bottom - top), Spot::Row(i)));

        let text = rect(r.x + 12.0, r.y + 8.0, r.w - 94.0, r.h - 16.0);
        match clip.kind {
            Kind::Image => {
                let mut size_x = text.x + 140.0;
                if let Some(Some(thumb)) = self.thumbs.get(&clip.id) {
                    let at = c.picture(thumb, clip.image_size(), rect(text.x, text.y, 128.0, 72.0), Align::Left, 3.0);
                    size_x = at.x + at.w + 12.0;
                }
                let (w, h) = clip.image_size();
                let room = rect(size_x, r.y, text.x + text.w - size_x, r.h);
                c.text(&format!("{w} × {h}"), Font::Small, t.faint, room, Align::Left);
            }
            Kind::Files => {
                let paths = history.text(clip, 0, 2000).unwrap_or_default();
                let many = paths.contains('\n');
                let name = |p: &str| p.rsplit('\\').find(|n| !n.is_empty()).unwrap_or(p).to_string();
                let names = paths.lines().map(name).collect::<Vec<_>>().join(", ");
                let first = paths.lines().next().unwrap_or("");
                let folder = first.trim_end_matches('\\').rsplit_once('\\').map_or("", |(folder, _)| folder);
                c.icon(if many { FILES } else { FILE }, Font::Icon, t.soft, rect(text.x, r.y, 20.0, r.h));
                let line = |y: f32, h: f32| rect(text.x + 32.0, text.y + y, text.w - 32.0, h);
                c.marked(&names, &self.query.marks(&names), Font::Body, t.text, line(1.0, 20.0), Align::Left);
                c.marked(folder, &self.query.marks(folder), Font::Small, t.faint, line(22.0, 16.0), Align::Left);
            }
            Kind::Text => {
                let line = snippet(history, clip, hit.at as usize);
                let marks = self.query.marks(&line);
                if clip.tall {
                    c.two_lines(&line, &marks, t.text, text);
                } else {
                    c.marked(&line, &marks, Font::Body, t.text, text, Align::Left);
                }
            }
        }

        let right = r.x + r.w - 8.0;
        if selected || hot {
            let y = r.y + 4.0;
            self.icon_button(if clip.pinned { UNPIN } else { PIN }, rect(right - 56.0, y, 28.0, 28.0), Spot::Pin(i), spots);
            self.icon_button(TRASH, rect(right - 28.0, y, 28.0, 28.0), Spot::Delete(i), spots);
        } else {
            let label = time::ago(clip.time);
            let space = rect(right - 90.0, r.y + 8.0, 90.0, 20.0);
            c.text(&label, Font::Small, t.faint, space, Align::Right);
            if clip.pinned {
                let x = right - c.width(&label, Font::Small) - 18.0;
                c.icon(PINNED, Font::SmallIcon, t.accent, rect(x, space.y, 14.0, 20.0));
            }
        }
    }

    fn pane(&self, history: Option<&History>, spots: &mut Vec<(Rect, Spot)>) {
        let (c, t) = (&self.canvas, &self.canvas.theme);
        c.fill(rect(LIST_W, 0.0, PANE_W, HEIGHT), t.layer);
        c.fill(rect(LIST_W, 0.0, 1.0, HEIGHT), t.stroke);
        let Some(clip) = history.and_then(|h| self.clip(h)) else { return };
        let (w, h) = Self::picture_space();
        let x = LIST_W + 16.0;
        match &self.shown {
            Some((_, Shown::Text { layout, height })) => {
                c.clip(rect(LIST_W + 1.0, 0.0, PANE_W - 1.0, h + 12.0), || {
                    c.draw(layout, x, 14.0 - self.pane_scroll.round(), t.text);
                });
                if *height > h - 14.0 {
                    let bar = (h * h / height).max(28.0);
                    let y = 6.0 + self.pane_scroll / (height - h + 14.0) * (h - bar);
                    c.round(rect(LIST_W + PANE_W - 6.0, y, 3.0, bar), 1.5, t.faint);
                }
            }
            Some((_, Shown::Picture { bitmap: Some(bitmap), .. })) => {
                c.picture(bitmap, clip.image_size(), rect(LIST_W + 12.0, 12.0, w, h), Align::Center, 3.0);
            }
            Some((_, Shown::Picture { bitmap: None, .. })) => {
                let r = rect(x, 12.0, w - 8.0, h);
                c.text("This picture's file is gone.", Font::Body, t.soft, r, Align::Center);
            }
            None => {}
        }
        let what = match clip.kind {
            Kind::Image => {
                let (w, h) = clip.image_size();
                format!("{w} × {h} image, {}", size(clip.image_bytes()))
            }
            Kind::Files => "Files, copied by location".to_string(),
            Kind::Text if clip.format == Format::Plain => format!("Text, {}", size(clip.text_len() as u32)),
            Kind::Text => format!("Formatted text, {}", size(clip.text_len() as u32)),
        };
        let line = format!("{what}, copied {}", time::copied(clip.time));
        c.text(&line, Font::Small, t.faint, rect(x, HEIGHT - 76.0, PANE_W - 32.0, 20.0), Align::Left);
        let y = HEIGHT - 48.0;
        let paste = c.button("Paste", x, y, true, self.hot == Some(Spot::Paste), false);
        spots.push((paste, Spot::Paste));
        if clip.format != Format::Plain {
            let hot = self.hot == Some(Spot::Plain);
            spots.push((c.button("Without formatting", paste.x + paste.w + 8.0, y, false, hot, false), Spot::Plain));
        }
    }
}

fn row_height(clip: &Clip) -> i32 {
    match clip.kind {
        Kind::Image => 88,
        Kind::Files => 56,
        Kind::Text if clip.tall => 56,
        Kind::Text => 36,
    }
}

/// One flowing line of text for the list. When the match sits far in, it starts just before it.
fn snippet(history: &History, clip: &Clip, at: usize) -> String {
    let from = if at > 40 { at - 24 } else { 0 };
    let text = history.text(clip, from, 400).unwrap_or_default();
    let mut rest = &text[..];
    let mut line = String::with_capacity(text.len());
    if from > 0 {
        // Start on a whole word, unless the match is inside one very long word.
        let skip = text.char_indices().find(|(i, c)| c.is_whitespace() || *i >= 24).map_or(0, |(i, _)| i);
        rest = &text[skip..];
        line.push('…');
    }
    for (i, word) in rest.split_whitespace().enumerate() {
        if i > 0 {
            line.push(' ');
        }
        line.push_str(word);
    }
    line
}

fn size(bytes: u32) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", bytes / 1024),
        _ => format!("{:.1} MB", bytes as f32 / 1_048_576.0),
    }
}
