use super::*;
use crate::search::{Corpus, Query, browse};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("bc-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        Folder(std::env::temp_dir().join(name))
    }
    fn open(&self) -> History {
        History::open(&self.0).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn add(h: &mut History, text: &str) -> u32 {
    h.add_text(Kind::Text, text, Format::Plain, b"", 0).unwrap().unwrap()
}

fn image(h: &mut History, bytes: &[u8]) -> u32 {
    h.add_image(bytes, b"thumb", (1920, 1080), 0).unwrap().unwrap()
}

/// What the user sees, top to bottom.
fn shown(h: &History, typed: &str) -> Vec<String> {
    let query = Query::new(typed);
    let hits = if query.is_empty() {
        browse(h.clips(), &query)
    } else {
        Corpus::load(&h.log_path(), h.clips()).unwrap().search(h.clips(), &query, 8)
    };
    let name = |c: &Clip| if c.kind == Kind::Image { format!("image {}", c.id) } else { h.full_text(c).unwrap() };
    hits.iter().map(|hit| name(&h.clips()[hit.clip as usize])).collect()
}

#[test]
fn survives_a_restart() {
    let f = Folder::new();
    let mut h = f.open();
    let first = add(&mut h, "first");
    let pin = add(&mut h, "second");
    let gone = add(&mut h, "third");
    let bold = h.add_text(Kind::Text, "bold", Format::Html, b"<b>bold</b>", 5).unwrap().unwrap();
    h.add_text(Kind::Files, "C:\\a.txt\nC:\\b.txt", Format::Plain, b"", 6).unwrap();
    let picture = image(&mut h, b"png bytes");
    h.set_pinned(pin, true).unwrap();
    h.delete(gone).unwrap();
    h.touch(first, 9).unwrap();
    let before = shown(&h, "");
    drop(h);
    let h = f.open();
    assert_eq!(shown(&h, ""), before);
    assert_eq!(before, ["second", "first", "image 6", "C:\\a.txt\nC:\\b.txt", "bold"]);
    let bold = &h.clips()[h.position(bold).unwrap()];
    assert_eq!((bold.format, h.formatting(bold).unwrap()), (Format::Html, b"<b>bold</b>".to_vec()));
    assert_eq!(h.clips()[h.position(picture).unwrap()].image_size(), (1920, 1080));
    assert_eq!(fs::read(h.image_path(picture)).unwrap(), b"png bytes");
}

#[test]
fn a_crash_loses_only_the_copy_being_saved() {
    let f = Folder::new();
    let mut h = f.open();
    add(&mut h, "safe");
    let good = h.end;
    add(&mut h, "being saved when the power went out");
    let (path, end) = (h.log_path(), h.end);
    drop(h);
    let full = fs::read(&path).unwrap();
    for cut in good..end {
        fs::write(&path, &full[..cut as usize]).unwrap();
        let mut h = f.open();
        assert_eq!(shown(&h, ""), ["safe"], "cut at {cut}");
        add(&mut h, "next");
        drop(h);
        assert_eq!(shown(&f.open(), ""), ["next", "safe"]);
    }
}

#[test]
fn a_damaged_record_does_not_take_the_rest_with_it() {
    let f = Folder::new();
    let mut h = f.open();
    add(&mut h, "before");
    let start = h.end as usize;
    add(&mut h, "damaged");
    let end = h.end as usize;
    add(&mut h, "after");
    let path = h.log_path();
    drop(h);
    let full = fs::read(&path).unwrap();
    for i in start..end {
        let mut bytes = full.clone();
        bytes[i] ^= 0x55;
        fs::write(&path, &bytes).unwrap();
        assert_eq!(shown(&f.open(), ""), ["after", "before"], "byte {i}");
    }
}

#[test]
fn refuses_a_file_that_is_not_ours() {
    let f = Folder::new();
    fs::create_dir_all(&f.0).unwrap();
    fs::write(f.0.join(LOG), "someone else's file").unwrap();
    assert!(History::open(&f.0).is_err());
    assert_eq!(fs::read(f.0.join(LOG)).unwrap(), b"someone else's file");
}

#[test]
fn only_one_app_can_have_it_open() {
    let f = Folder::new();
    let _h = f.open();
    assert!(History::open(&f.0).is_err());
}

#[test]
fn duplicates_move_to_the_top() {
    let f = Folder::new();
    let mut h = f.open();
    let first = add(&mut h, "hello");
    add(&mut h, "other");
    assert_eq!(add(&mut h, "hello"), first);
    assert_eq!(shown(&h, ""), ["hello", "other"]);
    add(&mut h, "hello ");
    add(&mut h, "Hello");
    assert_eq!(shown(&h, ""), ["Hello", "hello ", "hello", "other"]);
    let a = image(&mut h, b"same");
    assert_eq!(image(&mut h, b"same"), a);
    assert_ne!(image(&mut h, b"diff"), a);
}

#[test]
fn a_duplicate_takes_the_newest_formatting_and_keeps_its_pin() {
    let f = Folder::new();
    let mut h = f.open();
    let id = h.add_text(Kind::Text, "hello", Format::Html, b"<b>hello</b>", 0).unwrap().unwrap();
    h.set_pinned(id, true).unwrap();
    assert_eq!(add(&mut h, "hello"), id);
    drop(h);
    let h = f.open();
    assert_eq!(h.clips().len(), 1);
    assert!(h.clips()[0].pinned);
    assert_eq!(h.clips()[0].format, Format::Plain);
}

#[test]
fn deleted_text_is_really_gone_from_disk() {
    let f = Folder::new();
    let mut h = f.open();
    add(&mut h, "keep me");
    let id = add(&mut h, "hunter2 secret");
    h.delete(id).unwrap();
    h.tidy().unwrap();
    assert!(memchr::memmem::find(&fs::read(h.log_path()).unwrap(), b"hunter2").is_none());
    add(&mut h, "still works");
    drop(h);
    assert_eq!(shown(&f.open(), ""), ["still works", "keep me"]);
}

#[test]
fn clear_keeps_pins() {
    let f = Folder::new();
    let mut h = f.open();
    let pin = add(&mut h, "pinned");
    add(&mut h, "loose");
    let picture = image(&mut h, b"img");
    h.set_pinned(pin, true).unwrap();
    h.clear().unwrap();
    assert_eq!(shown(&h, ""), ["pinned"]);
    assert!(!h.image_path(picture).exists());
    drop(h);
    assert_eq!(shown(&f.open(), ""), ["pinned"]);
}

#[test]
fn oldest_images_go_first_but_never_pinned_ones_or_text() {
    let f = Folder::new();
    let mut h = f.open();
    h.image_limit = 25;
    add(&mut h, "text stays");
    let pinned = image(&mut h, &[0; 10]);
    h.set_pinned(pinned, true).unwrap();
    let ids: Vec<u32> = (1..5u8).map(|i| image(&mut h, &[i; 10])).collect();
    let name = |id: u32| format!("image {id}");
    assert_eq!(shown(&h, ""), [name(pinned), name(ids[3]), name(ids[2]), "text stays".into()]);
    assert!(!h.image_path(ids[0]).exists());
    // One image over the limit on its own is still kept.
    let big = image(&mut h, &[9; 40]);
    assert!(h.position(big).is_some());
}

#[test]
fn too_big_is_skipped() {
    let f = Folder::new();
    let mut h = f.open();
    assert_eq!(h.add_text(Kind::Text, &"a".repeat(CLIP_LIMIT + 1), Format::Plain, b"", 0).unwrap(), None);
    assert!(h.clips().is_empty());
}

#[test]
fn moving_takes_everything_and_leaves_other_files_alone() {
    let (from, to, other) = (Folder::new(), Folder::new(), Folder::new());
    let mut h = from.open();
    add(&mut h, "text");
    let picture = image(&mut h, b"img");
    fs::write(from.0.join("holiday.txt"), "not ours").unwrap();
    // If the new place can't be remembered, nothing changes.
    assert!(h.move_to(&to.0, || Err(io::ErrorKind::PermissionDenied.into())).is_err());
    assert!(!to.0.exists());
    assert_eq!(h.clips().len(), 2);
    h.move_to(&to.0, || Ok(())).unwrap();
    add(&mut h, "after the move");
    assert_eq!(shown(&h, ""), ["after the move".into(), format!("image {picture}"), "text".to_string()]);
    assert_eq!(fs::read(h.image_path(picture)).unwrap(), b"img");
    assert!(!History::exists(&from.0));
    assert_eq!(fs::read(from.0.join("holiday.txt")).unwrap(), b"not ours");
    // Never moves on top of another History.
    let mut taken = other.open();
    add(&mut taken, "already here");
    drop(taken);
    assert!(h.move_to(&other.0, || Ok(())).is_err());
    assert_eq!(h.clips().len(), 3);
    assert_eq!(shown(&other.open(), ""), ["already here"]);
}

#[test]
fn text_cut_in_the_middle_of_a_letter_is_still_valid() {
    let f = Folder::new();
    let mut h = f.open();
    add(&mut h, "আমার সোনার বাংলা 😀 café");
    let clip = h.clips()[0].clone();
    for from in 0..clip.text_len() {
        for max in 0..12 {
            assert!(!h.text(&clip, from, max).unwrap().contains('\u{fffd}'));
        }
    }
}

const GITHUB: &str = "https://github.com/rust-lang/rust/issues/71331";
const INVOICE: &str = "March 2026 invoice, paid by bank transfer";
const SELECT: &str = "SELECT name FROM invoices WHERE paid = 0";
const REPORT: &str = "D:\\Work\\report-final.xlsx";

fn sample() -> (Folder, History) {
    let f = Folder::new();
    let mut h = f.open();
    for text in [
        "winget install Git.Git",
        "The migration of birds",
        "Your booking is confirmed. Seats F11 and F12",
        INVOICE,
        SELECT,
        "an image is worth a thousand words",
        "digital",
        GITHUB,
        "আমার সোনার বাংলা",
        "Straße in München",
    ] {
        add(&mut h, text);
    }
    image(&mut h, b"one");
    h.add_text(Kind::Files, REPORT, Format::Plain, b"", 0).unwrap();
    (f, h)
}

#[test]
fn best_match_comes_first() {
    let (_f, h) = sample();
    for (typed, expect) in [
        ("gthb", GITHUB),
        ("githbu", GITHUB),
        ("71331", GITHUB),
        ("invoice march", INVOICE),
        ("INVOICE", SELECT),
        ("invocie", INVOICE),
        ("bookng", "Your booking is confirmed. Seats F11 and F12"),
        ("migrtion", "The migration of birds"),
        ("report xlsx", REPORT),
        ("/file", REPORT),
        ("/file report", REPORT),
        ("সোনার", "আমার সোনার বাংলা"),
        ("münchen", "Straße in München"),
    ] {
        assert_eq!(shown(&h, typed).first().map_or("", |s| s), expect, "typed {typed}");
    }
    // The start of a word beats the middle of one, even when it is older.
    assert_eq!(shown(&h, "git")[..3], [GITHUB, "winget install Git.Git", "digital"]);
    assert!(shown(&h, "zebra").is_empty());
    assert!(shown(&h, "/file zebra").is_empty());
}

#[test]
fn image_shows_pictures_first_and_slash_image_only_pictures() {
    let (_f, h) = sample();
    assert_eq!(shown(&h, "image"), ["image 11", "an image is worth a thousand words"]);
    for typed in ["/image", "/images", "/im", "/image 1920"] {
        assert_eq!(shown(&h, typed), ["image 11"], "{typed}");
    }
    assert!(shown(&h, "/image 640").is_empty());
}

#[test]
fn slash_pinned_shows_pins() {
    let (_f, mut h) = sample();
    h.set_pinned(2, true).unwrap();
    assert_eq!(shown(&h, "/pin"), ["The migration of birds"]);
    assert_eq!(shown(&h, "")[0], "The migration of birds");
}

#[test]
fn marks_point_at_what_matched() {
    let marked = |typed: &str, shown: &str| -> Vec<String> {
        Query::new(typed).marks(shown).into_iter().map(|r| shown[r].to_string()).collect()
    };
    assert_eq!(marked("git", "winget install Git.Git"), ["Git", "Git"]);
    assert_eq!(marked("gthb", "see github.com").concat(), "gthb");
    assert_eq!(marked("githbu", "see github.com"), ["github"]);
    assert_eq!(marked("invoice march", "March 2026 invoice"), ["March", "invoice"]);
    assert_eq!(marked("münchen", "Straße in München"), ["München"]);
    assert!(marked("", "anything").is_empty());
}

#[test]
fn marks_never_split_a_letter() {
    for (typed, shown) in [("cafe", "café"), ("cafe", "un café noir"), ("munch", "münch"), ("strase", "straße"), ("abcd", "abcé")] {
        for mark in Query::new(typed).marks(shown) {
            assert!(shown.is_char_boundary(mark.start) && shown.is_char_boundary(mark.end), "{typed} in {shown}: {mark:?}");
        }
    }
}

#[test]
fn deleted_text_is_wiped_even_if_the_app_was_killed_first() {
    let f = Folder::new();
    let mut h = f.open();
    add(&mut h, "keep me");
    let id = add(&mut h, "hunter2 secret");
    h.delete(id).unwrap();
    drop(h);
    let h = f.open();
    assert!(memchr::memmem::find(&fs::read(h.log_path()).unwrap(), b"hunter2").is_none());
    assert_eq!(shown(&h, ""), ["keep me"]);
}

#[test]
fn deleting_an_image_does_not_rewrite_all_the_text() {
    let f = Folder::new();
    let mut h = f.open();
    add(&mut h, "text");
    let picture = image(&mut h, b"img");
    h.delete(picture).unwrap();
    let end = h.end;
    h.tidy().unwrap();
    assert_eq!(h.end, end);
}

#[test]
fn a_much_used_history_opens_quickly() {
    let f = Folder::new();
    let mut h = f.open();
    drop(std::mem::take(&mut h.clips));
    let mut log = MAGIC.to_vec();
    let count = 60_000u32;
    // The order a tidied history ends up in after lots of pasting: newest first by use, not by id.
    for i in 0..count {
        let id = i * 7919 % count + 1;
        let text = format!("clip {id}");
        let clip = Clip {
            hash: fingerprint(0, text.as_bytes()), at: 0, time: 0, id, size: text.len() as u32, extra: 0,
            kind: Kind::Text, format: Format::Plain, pinned: false, tall: false,
        };
        log.extend(add_record(&clip, text.as_bytes(), b""));
    }
    for i in 0..count / 2 {
        let mut touch = vec![TOUCH];
        touch.extend((i * 31 % count + 1).to_le_bytes());
        touch.extend(1i64.to_le_bytes());
        log.extend(frame(&touch));
    }
    drop(h);
    fs::write(f.0.join(LOG), &log).unwrap();
    let t = Instant::now();
    let h = f.open();
    println!("{count} clips in mixed order, {} uses: {:?}", count / 2, t.elapsed());
    assert_eq!(h.clips().len(), count as usize);
    assert_eq!(h.full_text(h.clips().last().unwrap()).unwrap(), format!("clip {}", (count / 2 - 1) * 31 % count + 1));
    assert!(t.elapsed().as_millis() < 1000);
}

/// cargo test --release speed -- --ignored --nocapture
#[test]
#[ignore]
fn speed() {
    let f = Folder::new();
    let words = "invoice server photo report meeting github transfer window kernel coffee build release \
                 search river contract design music update folder travel";
    let words: Vec<&str> = words.split_whitespace().collect();
    let mut seed = 7u64;
    let mut random = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n
    };
    fs::create_dir_all(f.0.join(IMAGES)).unwrap();
    let mut log = MAGIC.to_vec();
    for id in 1..=100_000u32 {
        let mut text = format!("{id}");
        while text.len() < 200 {
            text.push(' ');
            text.push_str(words[random(words.len())]);
            for _ in 0..random(4) {
                text.push((b'a' + random(26) as u8) as char)
            }
        }
        let clip = Clip {
            hash: fingerprint(0, text.as_bytes()),
            at: 0,
            time: 0,
            id,
            size: text.len() as u32,
            extra: 0,
            kind: Kind::Text,
            format: Format::Plain,
            pinned: false,
            tall: false,
        };
        log.extend(add_record(&clip, text.as_bytes(), b""));
    }
    fs::write(f.0.join(LOG), &log).unwrap();
    let t = Instant::now();
    let mut h = f.open();
    println!("open {} clips, {} MB: {:?}", h.clips().len(), log.len() >> 20, t.elapsed());
    let t = Instant::now();
    let c = Corpus::load(&h.log_path(), h.clips()).unwrap();
    println!("load text for searching: {:?}", t.elapsed());
    for typed in ["i", "in", "invoice", "invoice march", "coffee river", "zebra", "gthb", "invocie", "kernle realese"] {
        let query = Query::new(typed);
        let mut times: Vec<_> = (0..20)
            .map(|_| {
                let t = Instant::now();
                std::hint::black_box(c.search(h.clips(), &query, 8));
                t.elapsed()
            })
            .collect();
        times.sort();
        let hits = c.search(h.clips(), &query, 8).len();
        println!("{typed:>16}: middle {:?}, worst {:?}, {hits} hits", times[10], times[19]);
    }
    let old = h.full_text(&h.clips()[50].clone()).unwrap();
    let t = Instant::now();
    add(&mut h, &old);
    println!("look through everything for a duplicate, then save: {:?}", t.elapsed());
    let t = Instant::now();
    add(&mut h, "brand new");
    println!("save a new clip: {:?}", t.elapsed());
}
