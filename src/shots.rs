//! Pictures of every screen, drawn without opening a window. Debug builds only.
//! `cargo run -- --shots <folder>`

use crate::dialog::{Dialog, Page};
use crate::draw::*;
use crate::history::{Format, History, Kind};
use crate::panel::{HEIGHT, LIST_W, Panel};
use crate::{image, time};
use std::path::{Path, PathBuf};

const ACCENTS: (Color, Color) = (0xEC968EFF, 0xBB2D2DFF);

fn fake_screenshot(kind: u32) -> image::Saved {
    let (w, h) = if kind == 0 { (1920, 1080) } else { (900, 1200) };
    let picture = image::blank(w, h).unwrap();
    let theme = Theme::new(kind == 1, ACCENTS);
    let c = Canvas::for_picture(&picture, 2.0, theme).unwrap();
    let (w, h) = (w as f32 / 2.0, h as f32 / 2.0);
    c.paint(|| {
        c.fill(rect(0.0, 0.0, w, h), if kind == 0 { 0x5B7C8DFF } else { 0x1F1F1FFF });
        if kind == 0 {
            c.round(rect(w / 2.0 - 220.0, 150.0, 440.0, 200.0), 8.0, 0xFFFFFFFF);
            c.text("Can't open this file", Font::Title, 0x111111FF, rect(w / 2.0 - 196.0, 176.0, 400.0, 28.0), Align::Left);
            let body = "report-final.xlsx is open in another program.";
            c.text(body, Font::Body, 0x444444FF, rect(w / 2.0 - 196.0, 212.0, 400.0, 20.0), Align::Left);
        } else {
            for i in 0..20 {
                let x = 24.0 + (i % 4) as f32 * 20.0;
                c.round(rect(x, 30.0 + i as f32 * 27.0, 120.0 + (i * 37 % 190) as f32, 9.0), 4.0, 0x9CDCFEFF);
            }
        }
    })
    .unwrap();
    let png = image::png_of(&picture).unwrap();
    image::prepare(image::Raw::Png(png)).unwrap()
}

pub fn sample(folder: &Path) -> History {
    let _ = std::fs::remove_dir_all(folder);
    let mut h = History::open(folder).unwrap();
    let now = time::now();
    let text = |h: &mut History, s: &str, age: i64| h.add_text(Kind::Text, s, Format::Plain, b"", now - age).unwrap().unwrap();
    let (min, hour, day) = (60, 3600, 86400);
    text(&mut h, "The quieter version is better. Keep the second take and cut the first four seconds.", 400 * day);
    text(&mut h, "2 cups rice, 1 onion, 4 eggs, green chillies, coriander 🍳", 12 * day);
    text(&mut h, "thread 'main' panicked at src/store.rs:88:14:\nindex out of bounds: the len is 3 but the index is 3", 4 * day);
    text(&mut h, "winget install Git.Git", 3 * day);
    text(&mut h, "আমার সোনার বাংলা, আমি তোমায় ভালোবাসি", 2 * day);
    text(&mut h, "March 2026 invoice, paid by bank transfer", 30 * hour);
    let files = "D:\\Videos\\Edit\\intro.mp4\nD:\\Videos\\Edit\\voiceover.wav\nD:\\Videos\\Edit\\thumbnail.png";
    h.add_text(Kind::Files, files, Format::Plain, b"", now - 5 * hour).unwrap();
    text(&mut h, "#D24444", 3 * hour);
    let table = "Month\tRent\tFood\nSeptember\t14,000\t5,880\nOctober\t14,000\t7,120\nNovember\t14,500\t6,430";
    h.add_text(Kind::Text, table, Format::Html, b"<table>", now - hour).unwrap();
    let tall = fake_screenshot(1);
    h.add_image(&tall.png, &tall.thumb, tall.size, now - 31 * min).unwrap();
    h.add_text(Kind::Files, "D:\\Work\\December\\report-final.xlsx", Format::Plain, b"", now - 24 * min).unwrap();
    text(&mut h, "cargo build --release", 11 * min);
    let long = "The file is open somewhere else, so saving fails without telling you. Close Excel first, then run \
                the export again and check that the row count matches.\n\nIf it still fails, send me the log from \
                today and I will look tonight.";
    h.add_text(Kind::Text, long, Format::Html, b"<p>", now - 6 * min).unwrap();
    let wide = fake_screenshot(0);
    h.add_image(&wide.png, &wide.thumb, wide.size, now - 2 * min).unwrap();
    text(&mut h, "https://github.com/rust-lang/rust/issues/71331", 5);
    let a = text(&mut h, "git log --oneline --graph --all", 20 * day);
    let b = text(&mut h, "Flat 4B, House 27, Road 11\nCall when you reach the gate, the bell is broken", 41 * day);
    h.set_pinned(a, true).unwrap();
    h.set_pinned(b, true).unwrap();
    h
}

struct Shot<'a> {
    name: &'a str,
    dark: bool,
    typed: &'a str,
    preview: bool,
    paused: bool,
    down: usize,
    scale: f32,
}

pub fn take(to: &str) {
    let to = PathBuf::from(to);
    std::fs::create_dir_all(&to).unwrap();
    let folder = std::env::temp_dir().join("bc-shots");
    let mut history = Some(sample(&folder));
    let base = Shot { name: "", dark: true, typed: "", preview: false, paused: false, down: 0, scale: 1.0 };
    for s in [
        Shot { name: "list-dark", ..base },
        Shot { name: "list-light", dark: false, down: 1, ..base },
        Shot { name: "list-scrolled", down: 12, paused: true, ..base },
        Shot { name: "preview-dark", preview: true, down: 1, ..base },
        Shot { name: "preview-text", preview: true, down: 2, ..base },
        Shot { name: "preview-light", preview: true, dark: false, down: 5, ..base },
        Shot { name: "search-typo", typed: "githbu", ..base },
        Shot { name: "search-in", typed: "in", preview: true, dark: false, ..base },
        Shot { name: "search-image", typed: "/image", preview: true, ..base },
        Shot { name: "search-none", typed: "zebra", ..base },
        Shot { name: "scale-150", down: 3, scale: 1.5, preview: true, ..base },
        // At 200% for the release page and README.
        Shot { name: "release-list-dark", scale: 2.0, ..base },
        Shot { name: "release-list-light", dark: false, scale: 2.0, ..base },
        Shot { name: "release-typo-dark", typed: "githbu", scale: 2.0, ..base },
        Shot { name: "release-typo-light", typed: "githbu", dark: false, scale: 2.0, ..base },
        Shot { name: "release-preview-dark", preview: true, down: 1, scale: 2.0, ..base },
        Shot { name: "release-preview-light", preview: true, dark: false, down: 1, scale: 2.0, ..base },
        Shot { name: "release-image-dark", typed: "/image", preview: true, scale: 2.0, ..base },
        Shot { name: "release-image-light", typed: "/image", preview: true, dark: false, scale: 2.0, ..base },
    ] {
        let width = if s.preview { Panel::FULL_WIDTH } else { LIST_W };
        let picture = image::blank((width * s.scale) as u32, (HEIGHT * s.scale) as u32).unwrap();
        let canvas = Canvas::for_picture(&picture, s.scale, Theme::new(s.dark, ACCENTS)).unwrap();
        let mut panel = Panel::new(canvas, history.as_ref(), s.preview, s.paused);
        panel.search(history.as_ref(), s.typed.to_string());
        for _ in 0..s.down {
            panel.key(&mut history, windows::Win32::UI::Input::KeyboardAndMouse::VK_DOWN, false, false);
        }
        assert!(panel.paint(history.as_ref(), ""));
        if let Some(id) = panel.wanted_picture(history.as_ref()) {
            let (w, h) = Panel::picture_space();
            let fit = ((w * s.scale) as u32, (h * s.scale) as u32);
            let pixels = image::load(&history.as_ref().unwrap().image_path(id), fit).unwrap();
            panel.picture_ready(id, &pixels);
            assert!(panel.paint(history.as_ref(), ""));
        }
        std::fs::write(to.join(format!("{}.png", s.name)), image::png_of(&picture).unwrap()).unwrap();
    }
    let shoot = |name: &str, dark: bool, history: Option<&History>, trouble: &str| {
        let picture = image::blank(LIST_W as u32, HEIGHT as u32).unwrap();
        let canvas = Canvas::for_picture(&picture, 1.0, Theme::new(dark, ACCENTS)).unwrap();
        assert!(Panel::new(canvas, history, false, false).paint(history, trouble));
        std::fs::write(to.join(format!("{name}.png")), image::png_of(&picture).unwrap()).unwrap();
    };
    let empty_folder = std::env::temp_dir().join("bc-shots-empty");
    let empty = History::open(&empty_folder).unwrap();
    shoot("empty", true, Some(&empty), "");
    shoot("missing", false, None, "D:\\Clipboard isn't there.");
    empty.destroy();

    let setup = |win_v, folder: &str, risk| Page::Setup {
        win_v,
        startup: true,
        folder: folder.into(),
        risk,
        problem: String::new(),
        busy: false,
    };
    let cloud = "This folder syncs to the cloud, so everything you copy would be uploaded. Pick a folder that stays on this PC.";
    for (name, dark, page) in [
        ("setup", true, setup(true, "C:\\Users\\You\\AppData\\Local\\BetterClipboard", None)),
        ("setup-risky", false, setup(false, "C:\\Users\\You\\OneDrive\\BetterClipboard", Some(cloud))),
        ("clear", true, Page::Clear { clips: 22, pins: 2 }),
        ("uninstall", false, Page::Uninstall),
    ] {
        let mut height = 100.0;
        for _ in 0..2 {
            let picture = image::blank(page.width() as u32, height as u32).unwrap();
            let canvas = Canvas::for_picture(&picture, 1.0, Theme::new(dark, ACCENTS)).unwrap();
            height = Dialog::new(canvas, page.clone()).paint();
            std::fs::write(to.join(format!("{name}.png")), image::png_of(&picture).unwrap()).unwrap();
        }
    }
    history.unwrap().destroy();
}
