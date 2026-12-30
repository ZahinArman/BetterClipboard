//! The app's few windows besides the panel: first launch, and the questions before something permanent.

use crate::draw::*;
use std::path::PathBuf;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

const PAD: f32 = 24.0;
const CHECK: char = '\u{E73E}';

#[derive(Clone, PartialEq, Debug)]
pub enum Page {
    Setup { win_v: bool, startup: bool, folder: PathBuf, risk: Option<&'static str>, problem: String, busy: bool },
    Clear { clips: usize, pins: usize },
    Uninstall,
    /// Moving the History somewhere others may see it.
    Risky { folder: PathBuf, risk: &'static str },
    Note { title: String, body: String },
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Press {
    WinV,
    Startup,
    Folder,
    Finish,
    Clear,
    Move,
    UninstallKeep,
    UninstallAll,
    Close,
}

pub struct Dialog {
    pub canvas: Canvas,
    pub page: Page,
    spots: Vec<(Rect, Press)>,
    hot: Option<Press>,
    /// Where the mouse button went down. Letting go somewhere else does nothing.
    pub held: Option<Press>,
    focus: usize,
    /// Focus rings only show once the keyboard is used.
    keys: bool,
}

impl Page {
    pub fn width(&self) -> f32 {
        if matches!(self, Page::Setup { .. }) { 440.0 } else { 380.0 }
    }
    pub fn title(&self) -> String {
        match self {
            Page::Setup { .. } => "Set up BetterClipboard".into(),
            Page::Clear { clips: 1, .. } => "Delete 1 clip?".into(),
            Page::Clear { clips, .. } => format!("Delete {clips} clips?"),
            Page::Uninstall => "Uninstall BetterClipboard?".into(),
            Page::Risky { .. } => "Move your history there?".into(),
            Page::Note { title, .. } => title.clone(),
        }
    }
}

impl Dialog {
    pub fn new(canvas: Canvas, page: Page) -> Dialog {
        Dialog { canvas, page, spots: Vec::new(), hot: None, held: None, focus: usize::MAX, keys: false }
    }

    pub fn paint(&mut self) -> f32 {
        let mut spots = Vec::new();
        let mut height = 0.0;
        let _ = self.canvas.paint(|| height = self.draw(&mut spots));
        self.spots = spots;
        height
    }

    pub fn press_at(&self, x: f32, y: f32) -> Option<Press> {
        self.spots.iter().find(|(r, _)| r.has(x, y)).map(|(_, p)| *p)
    }

    pub fn mouse_move(&mut self, x: f32, y: f32) -> bool {
        let hot = self.press_at(x, y);
        std::mem::replace(&mut self.hot, hot) != hot
    }

    pub fn key(&mut self, key: VIRTUAL_KEY, shift: bool) -> Option<Press> {
        let count = self.spots.len();
        let at = if self.focus < count { self.focus } else { count.saturating_sub(1) };
        match key {
            VK_ESCAPE => return Some(Press::Close),
            // Before Tab was used, Enter means the highlighted button, but never for something permanent.
            VK_RETURN if !self.keys => {
                return match self.page {
                    Page::Setup { .. } => Some(Press::Finish),
                    Page::Note { .. } => Some(Press::Close),
                    _ => None,
                };
            }
            VK_SPACE if !self.keys => {}
            VK_RETURN | VK_SPACE => return self.spots.get(at).map(|(_, p)| *p),
            VK_TAB | VK_DOWN | VK_UP | VK_LEFT | VK_RIGHT if count > 0 => {
                let back = key == VK_UP || key == VK_LEFT || key == VK_TAB && shift;
                self.focus = match (self.keys, back) {
                    (false, _) => 0,
                    (true, false) => (at + 1) % count,
                    (true, true) => (at + count - 1) % count,
                };
                self.keys = true;
            }
            _ => {}
        }
        None
    }

    fn draw(&self, spots: &mut Vec<(Rect, Press)>) -> f32 {
        let (c, t) = (&self.canvas, &self.canvas.theme);
        let w = self.page.width() - PAD * 2.0;
        c.text(&self.page.title(), Font::Title, t.text, rect(PAD, PAD, w, 28.0), Align::Left);
        let mut y = PAD + 28.0;
        match &self.page {
            Page::Setup { win_v, startup, folder, risk, problem, busy } => {
                y += 16.0;
                let note = if *win_v {
                    "Turns off the Windows clipboard history, which may empty it. The taskbar restarts once."
                } else {
                    "Win+Alt+V opens it instead, and Windows keeps Win+V."
                };
                y = self.check(spots, Press::WinV, *win_v, "Open with Win+V", note, y, w);
                let note = "Copies are only saved while the app is running.";
                y = self.check(spots, Press::Startup, *startup, "Start with Windows", note, y, w);
                c.fill(rect(PAD, y, w, 1.0), t.stroke);
                y += 14.0;
                c.text("Save history in", Font::Body, t.text, rect(PAD, y, w, 20.0), Align::Left);
                y += 26.0;
                let change = c.width("Change", Font::Body) + 24.0;
                let path = rect(PAD, y, w - change - 8.0, 32.0);
                c.round(path, 4.0, t.fill);
                c.outline(path, 4.0, t.stroke);
                let inside = rect(path.x + 10.0, path.y, path.w - 20.0, path.h);
                c.text(&folder.to_string_lossy(), Font::Body, t.text, inside, Align::Left);
                self.button(spots, "Change", Press::Folder, PAD + w - change, y, false);
                y += 40.0;
                let quiet = "Anyone who can open this folder can read your history.";
                let (words, tint) = match (problem.is_empty(), risk) {
                    (false, _) => (problem.as_str(), t.danger),
                    (_, Some(risk)) => (*risk, t.danger),
                    _ => (quiet, t.soft),
                };
                y += self.paragraph(words, Font::Small, tint, PAD, y, w) + 14.0;
                c.fill(rect(PAD, y, w, 1.0), t.stroke);
                y += 14.0;
                for (key, does) in [
                    ("Enter", "Paste the selected clip"),
                    ("Shift+Enter", "Paste without formatting, stay open"),
                    ("Tab", "Show or hide the preview"),
                    ("Ctrl+P, Ctrl+D", "Pin, delete"),
                    ("/image, /file", "Search only those"),
                ] {
                    c.text(key, Font::SmallStrong, t.text, rect(PAD, y, 110.0, 18.0), Align::Left);
                    c.text(does, Font::Small, t.soft, rect(PAD + 118.0, y, w - 118.0, 18.0), Align::Left);
                    y += 22.0;
                }
                y += 16.0;
                let label = if *busy { "Setting up…" } else { "Finish setup" };
                self.buttons(spots, &[(label, Press::Finish, true)], y, w);
            }
            Page::Clear { clips, pins } => {
                let pinned = match pins {
                    0 => "This can't be undone.".to_string(),
                    1 => "Your pinned clip stays. This can't be undone.".into(),
                    n => format!("Your {n} pinned clips stay. This can't be undone."),
                };
                y += 6.0 + self.paragraph(&pinned, Font::Body, t.soft, PAD, y + 6.0, w) + 20.0;
                let label = if *clips == 1 { "Delete 1 clip".into() } else { format!("Delete {clips} clips") };
                self.buttons(spots, &[(&label, Press::Clear, true), ("Cancel", Press::Close, false)], y, w);
            }
            Page::Uninstall => {
                let body = "Win+V and the Windows clipboard history go back to how they were. \
                            If you keep your history, installing again picks it up.";
                y += 6.0 + self.paragraph(body, Font::Body, t.soft, PAD, y + 6.0, w) + 20.0;
                let choices = [
                    ("Delete history too", Press::UninstallAll, false),
                    ("Keep history", Press::UninstallKeep, true),
                    ("Cancel", Press::Close, false),
                ];
                self.buttons(spots, &choices, y, w);
            }
            Page::Risky { risk, .. } => {
                y += 6.0 + self.paragraph(risk, Font::Body, t.soft, PAD, y + 6.0, w) + 20.0;
                self.buttons(spots, &[("Move anyway", Press::Move, false), ("Cancel", Press::Close, true)], y, w);
            }
            Page::Note { body, .. } => {
                y += 6.0 + self.paragraph(body, Font::Body, t.soft, PAD, y + 6.0, w) + 20.0;
                self.buttons(spots, &[("OK", Press::Close, true)], y, w);
            }
        }
        y + 32.0 + PAD
    }

    fn paragraph(&self, text: &str, font: Font, tint: Color, x: f32, y: f32, w: f32) -> f32 {
        let Ok(layout) = self.canvas.layout(text, &[], font, w, 1000.0, true) else { return 0.0 };
        self.canvas.draw(&layout, x, y, tint);
        measure(&layout).1
    }

    fn check(&self, spots: &mut Vec<(Rect, Press)>, press: Press, on: bool, label: &str, note: &str, y: f32, w: f32) -> f32 {
        let (c, t) = (&self.canvas, &self.canvas.theme);
        let mark = rect(PAD, y, 20.0, 20.0);
        if on {
            c.round(mark, 4.0, t.accent);
            c.icon(CHECK, Font::SmallIcon, t.on_accent, mark);
        } else {
            c.round(mark, 4.0, t.fill);
            c.outline(mark, 4.0, t.faint);
        }
        if self.focused(spots.len()) {
            c.outline(rect(mark.x - 3.0, mark.y - 3.0, 26.0, 26.0), 6.0, t.text);
        }
        c.text(label, Font::Body, t.text, rect(PAD + 32.0, y, w - 32.0, 20.0), Align::Left);
        let h = 20.0 + self.paragraph(note, Font::Small, t.soft, PAD + 32.0, y + 20.0, w - 32.0);
        spots.push((rect(PAD, y, w, h), press));
        y + h + 14.0
    }

    fn focused(&self, i: usize) -> bool {
        self.keys && self.focus == i
    }

    fn button(&self, spots: &mut Vec<(Rect, Press)>, label: &str, press: Press, x: f32, y: f32, main: bool) {
        let r = self.canvas.button(label, x, y, main, self.hot == Some(press), self.focused(spots.len()));
        spots.push((r, press));
    }

    /// Lines buttons up against the right edge.
    fn buttons(&self, spots: &mut Vec<(Rect, Press)>, all: &[(&str, Press, bool)], y: f32, w: f32) {
        let width = |label: &str| self.canvas.width(label, Font::Body) + 24.0;
        let total: f32 = all.iter().map(|(label, ..)| width(label) + 8.0).sum::<f32>() - 8.0;
        let mut x = PAD + w - total;
        for (label, press, main) in all {
            self.button(spots, label, *press, x, y, *main);
            x += width(label) + 8.0;
        }
    }
}
