//! Drawing. Everything on screen goes through a Canvas, in units that don't change with display scaling.
//! It draws on the processor, not the graphics card: starting a graphics driver costs far more memory
//! than the whole rest of the app.

use std::ops::Range;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::core::{HSTRING, Interface, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

/// 0xRRGGBBAA
pub type Color = u32;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub const fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    pub fn pixels(&self, scale: f32) -> RECT {
        let px = |v: f32| (v * scale).round() as i32;
        RECT { left: px(self.x), top: px(self.y), right: px(self.x + self.w), bottom: px(self.y + self.h) }
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
    fn rounded(&self, radius: f32) -> D2D1_ROUNDED_RECT {
        D2D1_ROUNDED_RECT { rect: self.d2d(), radiusX: radius, radiusY: radius }
    }
}

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub accent: Color,
    pub on_accent: Color,
    pub panel: Color,
    /// Behind the preview.
    pub layer: Color,
    pub stroke: Color,
    pub fill: Color,
    pub hover: Color,
    pub selected: Color,
    pub text: Color,
    pub soft: Color,
    pub faint: Color,
    pub danger: Color,
}

impl Theme {
    /// `accents` are the user's accent colour in a version for dark and one for light mode.
    pub fn new(dark: bool, accents: (Color, Color)) -> Theme {
        let accent = if dark { accents.0 } else { accents.1 };
        let [r, g, b, _] = accent.to_be_bytes().map(|c| c as u32);
        let on_accent = if r * 299 + g * 587 + b * 114 > 140_000 { 0x000000FF } else { 0xFFFFFFFF };
        if dark {
            Theme {
                dark,
                accent,
                on_accent,
                panel: 0x2C2C2CFF,
                layer: 0x242424FF,
                stroke: 0xFFFFFF1A,
                fill: 0xFFFFFF0F,
                hover: 0xFFFFFF0F,
                selected: 0xFFFFFF17,
                text: 0xFFFFFFFF,
                soft: 0xFFFFFFC9,
                faint: 0xFFFFFF99,
                danger: 0xFF99A4FF,
            }
        } else {
            Theme {
                dark,
                accent,
                on_accent,
                panel: 0xF9F9F9FF,
                layer: 0xFFFFFFFF,
                stroke: 0x00000014,
                fill: 0xFFFFFFB3,
                hover: 0x0000000A,
                selected: 0x00000012,
                text: 0x000000E4,
                soft: 0x0000009E,
                faint: 0x00000099,
                danger: 0xC42B1CFF,
            }
        }
    }
}

/// What `top` looks like on `base`, as a solid colour. For parts Windows draws, which can't be see-through.
pub fn over(top: Color, base: Color) -> Color {
    let (t, b) = (top.to_be_bytes(), base.to_be_bytes());
    let mix = |i: usize| ((t[i] as u32 * t[3] as u32 + b[i] as u32 * (255 - t[3] as u32)) / 255) as u8;
    u32::from_be_bytes([mix(0), mix(1), mix(2), 255])
}

#[derive(Clone, Copy, PartialEq)]
pub enum Font {
    Body,
    Strong,
    Small,
    SmallStrong,
    Title,
    Icon,
    SmallIcon,
}

#[derive(Clone, Copy)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Pixels ready to draw: 4 bytes each, blue first, see-through parts already multiplied in.
pub struct Pixels {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

pub struct Canvas {
    pub theme: Theme,
    target: ID2D1RenderTarget,
    window: Option<ID2D1HwndRenderTarget>,
    brush: ID2D1SolidColorBrush,
    accent: ID2D1SolidColorBrush,
    write: IDWriteFactory,
    fonts: [IDWriteTextFormat; 7],
}

fn color(c: Color) -> D2D1_COLOR_F {
    let [r, g, b, a] = c.to_be_bytes().map(|v| v as f32 / 255.0);
    D2D1_COLOR_F { r, g, b, a }
}

fn target_properties(scale: f32) -> D2D1_RENDER_TARGET_PROPERTIES {
    D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0 * scale,
        dpiY: 96.0 * scale,
        ..Default::default()
    }
}

impl Canvas {
    pub fn for_window(hwnd: HWND, size: (u32, u32), scale: f32, theme: Theme) -> Result<Canvas> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let mut properties = target_properties(scale);
            properties.pixelFormat.alphaMode = D2D1_ALPHA_MODE_IGNORE;
            let window = factory.CreateHwndRenderTarget(
                &properties,
                &D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd,
                    pixelSize: D2D_SIZE_U { width: size.0, height: size.1 },
                    presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
                },
            )?;
            Canvas::new(window.cast()?, Some(window), theme)
        }
    }

    /// Draws into memory, for taking pictures of the interface.
    #[cfg(debug_assertions)]
    pub fn for_picture(
        picture: &windows::Win32::Graphics::Imaging::IWICBitmap,
        scale: f32,
        theme: Theme,
    ) -> Result<Canvas> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            Canvas::new(factory.CreateWicBitmapRenderTarget(picture, &target_properties(scale))?, None, theme)
        }
    }

    fn new(target: ID2D1RenderTarget, window: Option<ID2D1HwndRenderTarget>, theme: Theme) -> Result<Canvas> {
        unsafe {
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let font = |family, size: f32, bold: bool| -> Result<IDWriteTextFormat> {
                let weight = if bold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
                let format = write.CreateTextFormat(
                    family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )?;
                let height = match size as u32 {
                    20 => 28.0,
                    14 => 20.0,
                    _ => 16.0,
                };
                format.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, height, height * 0.75)?;
                Ok(format)
            };
            let text = w!("Segoe UI Variable Text");
            let icons = |size: f32| -> Result<IDWriteTextFormat> {
                let format = font(w!("Segoe Fluent Icons"), size, false)?;
                format.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_DEFAULT, 0.0, 0.0)?;
                Ok(format)
            };
            let fonts = [
                font(text, 14.0, false)?,
                font(text, 14.0, true)?,
                font(w!("Segoe UI Variable Small"), 12.0, false)?,
                font(w!("Segoe UI Variable Small"), 12.0, true)?,
                font(w!("Segoe UI Variable Display"), 20.0, true)?,
                icons(16.0)?,
                icons(12.0)?,
            ];
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = target.CreateSolidColorBrush(&color(theme.text), None)?;
            let accent = target.CreateSolidColorBrush(&color(theme.accent), None)?;
            Ok(Canvas { theme, target, window, brush, accent, write, fonts })
        }
    }

    pub fn resize(&self, size: (u32, u32)) {
        if let Some(window) = &self.window {
            let _ = unsafe { window.Resize(&D2D_SIZE_U { width: size.0, height: size.1 }) };
        }
    }

    pub fn paint(&self, work: impl FnOnce()) -> Result<()> {
        unsafe {
            self.target.BeginDraw();
            self.target.Clear(Some(&color(self.theme.panel)));
            work();
            self.target.EndDraw(None, None)
        }
    }

    fn with(&self, c: Color) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&color(c)) };
        &self.brush
    }

    pub fn fill(&self, r: Rect, c: Color) {
        unsafe { self.target.FillRectangle(&r.d2d(), self.with(c)) };
    }

    pub fn round(&self, r: Rect, radius: f32, c: Color) {
        unsafe { self.target.FillRoundedRectangle(&r.rounded(radius), self.with(c)) };
    }

    /// A one-unit line just inside the edge.
    pub fn outline(&self, r: Rect, radius: f32, c: Color) {
        let inside = rect(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0);
        unsafe { self.target.DrawRoundedRectangle(&inside.rounded(radius), self.with(c), 1.0, None) };
    }

    /// Only draws inside `r`.
    pub fn clip(&self, r: Rect, work: impl FnOnce()) {
        unsafe {
            self.target.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
            work();
            self.target.PopAxisAlignedClip();
        }
    }

    /// One line, cut with an ellipsis if it doesn't fit, centred from top to bottom.
    pub fn text(&self, text: &str, font: Font, c: Color, r: Rect, align: Align) {
        self.marked(text, &[], font, c, r, align);
    }

    /// Like `text`, with some parts highlighted.
    pub fn marked(&self, text: &str, marks: &[Range<usize>], font: Font, c: Color, r: Rect, align: Align) {
        let Ok(layout) = self.layout(text, marks, font, r.w, r.h, false) else { return };
        unsafe {
            let _ = layout.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }
        self.draw(&layout, r.x, r.y, c);
    }

    pub fn icon(&self, icon: char, font: Font, c: Color, r: Rect) {
        self.text(icon.encode_utf8(&mut [0; 4]), font, c, r, Align::Center);
    }

    /// At most two lines. DirectWrite can't end a wrapped text with an ellipsis, so the second line is drawn on its own.
    pub fn two_lines(&self, text: &str, marks: &[Range<usize>], c: Color, r: Rect) {
        let Ok(layout) = self.layout(text, marks, Font::Body, r.w, r.h, true) else { return };
        let mut count = 0;
        let _ = unsafe { layout.GetLineMetrics(None, &mut count) };
        let mut lines = vec![DWRITE_LINE_METRICS::default(); count as usize];
        let _ = unsafe { layout.GetLineMetrics(Some(&mut lines), &mut count) };
        if count <= 1 {
            return self.marked(text, marks, Font::Body, c, r, Align::Left);
        }
        if count == 2 {
            return self.draw(&layout, r.x, r.y, c);
        }
        let cut = byte_position(text, lines[0].length as usize);
        let half = |from: usize, to: usize| -> Vec<Range<usize>> {
            let part = |m: &Range<usize>| m.start.clamp(from, to) - from..m.end.clamp(from, to) - from;
            marks.iter().map(part).filter(|m| !m.is_empty()).collect()
        };
        let line = |y: f32| rect(r.x, r.y + y, r.w, 20.0);
        self.marked(&text[..cut], &half(0, cut), Font::Body, c, line(0.0), Align::Left);
        self.marked(&text[cut..], &half(cut, text.len()), Font::Body, c, line(20.0), Align::Left);
    }

    pub fn draw(&self, layout: &IDWriteTextLayout, x: f32, y: f32, c: Color) {
        let at = Vector2 { X: x, Y: y };
        unsafe { self.target.DrawTextLayout(at, layout, self.with(c), D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT) };
    }

    pub fn layout(
        &self,
        text: &str,
        marks: &[Range<usize>],
        font: Font,
        w: f32,
        h: f32,
        wrap: bool,
    ) -> Result<IDWriteTextLayout> {
        unsafe {
            let format = &self.fonts[font as usize];
            let wide: Vec<u16> = text.encode_utf16().collect();
            let layout = self.write.CreateTextLayout(&wide, format, w.max(0.0), h.max(0.0))?;
            if wrap {
                layout.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            } else {
                layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                let sign = self.write.CreateEllipsisTrimmingSign(format)?;
                let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
                layout.SetTrimming(&trim, &sign)?;
            }
            for mark in marks {
                let start = text[..mark.start].encode_utf16().count() as u32;
                let length = text[mark.clone()].encode_utf16().count() as u32;
                let range = DWRITE_TEXT_RANGE { startPosition: start, length };
                layout.SetFontWeight(DWRITE_FONT_WEIGHT_SEMI_BOLD, range)?;
                layout.SetDrawingEffect(&self.accent, range)?;
            }
            Ok(layout)
        }
    }

    pub fn width(&self, text: &str, font: Font) -> f32 {
        self.layout(text, &[], font, 2000.0, 100.0, false).map_or(0.0, |l| measure(&l).0.ceil())
    }

    pub fn bitmap(&self, pixels: &Pixels) -> Result<ID2D1Bitmap> {
        let format = D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };
        unsafe {
            self.target.CreateBitmap(
                D2D_SIZE_U { width: pixels.w, height: pixels.h },
                Some(pixels.data.as_ptr().cast()),
                pixels.w * 4,
                &D2D1_BITMAP_PROPERTIES { pixelFormat: format, dpiX: 96.0, dpiY: 96.0 },
            )
        }
    }

    /// Fits the picture inside `space`, never larger than its own size. Returns where it went.
    pub fn picture(&self, bitmap: &ID2D1Bitmap, full: (u32, u32), space: Rect, align: Align, radius: f32) -> Rect {
        let (w, h) = (full.0 as f32, full.1 as f32);
        let fit = (space.w / w).min(space.h / h).min(1.0);
        let (w, h) = ((w * fit).max(1.0), (h * fit).max(1.0));
        let x = match align {
            Align::Left => space.x,
            Align::Center => space.x + (space.w - w) / 2.0,
            Align::Right => space.x + space.w - w,
        };
        let r = rect(x.round(), (space.y + (space.h - h) / 2.0).round(), w, h);
        unsafe {
            let size = bitmap.GetSize();
            let brush = D2D1_BRUSH_PROPERTIES {
                opacity: 1.0,
                transform: Matrix3x2 {
                    M11: w / size.width,
                    M12: 0.0,
                    M21: 0.0,
                    M22: h / size.height,
                    M31: r.x,
                    M32: r.y,
                },
            };
            let smooth = D2D1_BITMAP_BRUSH_PROPERTIES {
                interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                ..Default::default()
            };
            if let Ok(brush) = self.target.CreateBitmapBrush(bitmap, Some(&smooth), Some(&brush)) {
                self.target.FillRoundedRectangle(&r.rounded(radius), &brush);
            }
        }
        r
    }

    /// A button with a label. Returns how wide it is.
    pub fn button(&self, label: &str, x: f32, y: f32, main: bool, hot: bool, focus: bool) -> Rect {
        let t = &self.theme;
        let r = rect(x, y, self.width(label, Font::Body) + 24.0, 32.0);
        if main {
            self.round(r, 4.0, if hot { t.accent & 0xFFFFFF00 | 0xE6 } else { t.accent });
        } else {
            self.round(r, 4.0, if hot { t.selected } else { t.fill });
            self.outline(r, 4.0, t.stroke);
        }
        self.text(label, Font::Body, if main { t.on_accent } else { t.text }, r, Align::Center);
        if focus {
            self.outline(rect(r.x - 3.0, r.y - 3.0, r.w + 6.0, r.h + 6.0), 6.0, t.text);
        }
        r
    }
}

/// Width and height of a text.
pub fn measure(layout: &IDWriteTextLayout) -> (f32, f32) {
    let mut m = DWRITE_TEXT_METRICS::default();
    let _ = unsafe { layout.GetMetrics(&mut m) };
    (m.widthIncludingTrailingWhitespace, m.height)
}

/// How far down the text the given byte sits.
pub fn line_of(layout: &IDWriteTextLayout, text: &str, byte: usize) -> f32 {
    let position = text[..byte].encode_utf16().count() as u32;
    let (mut x, mut y) = (0.0, 0.0);
    let mut m = DWRITE_HIT_TEST_METRICS::default();
    let _ = unsafe { layout.HitTestTextPosition(position, false, &mut x, &mut y, &mut m) };
    y
}

/// Turns a position counted in UTF-16 units into one counted in bytes.
fn byte_position(text: &str, units: usize) -> usize {
    let mut seen = 0;
    for (i, c) in text.char_indices() {
        if seen >= units {
            return i;
        }
        seen += c.len_utf16();
    }
    text.len()
}

/// Text in the form Windows functions take.
pub fn wide(text: &str) -> HSTRING {
    HSTRING::from(text)
}
