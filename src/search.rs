//! Finding Clips. All text sits in one block of memory while the panel is open,
//! so a key press is a straight run over that block.

use crate::history::{At, Clip, Kind};
use memchr::memmem::Finder;
use std::fs::File;
use std::io;
use std::ops::Range;
use std::path::Path;

/// Cannot appear in UTF-8, so a match never runs from one Clip into the next.
const SEPARATOR: u8 = 0xFF;
/// Loose matching only looks at the start of a Clip. Long texts contain almost everything.
const FUZZY_REACH: usize = 4096;

/// The lowercase text of every Clip, in the same order as the History.
pub struct Corpus {
    text: Vec<u8>,
    ends: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    /// Position of the Clip in the History.
    pub clip: u32,
    /// Where in its text the match starts.
    pub at: u32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tag {
    Only(Kind),
    Pinned,
}

const TAGS: [(&str, Tag); 4] = [
    ("image", Tag::Only(Kind::Image)),
    ("file", Tag::Only(Kind::Files)),
    ("text", Tag::Only(Kind::Text)),
    ("pinned", Tag::Pinned),
];

#[derive(Default)]
pub struct Query {
    phrase: Vec<u8>,
    words: Vec<Vec<u8>>,
    tag: Option<Tag>,
    images_first: bool,
}

impl Query {
    pub fn new(typed: &str) -> Query {
        let mut rest = typed.trim();
        let mut tag = None;
        if let Some(t) = rest.strip_prefix('/') {
            let name = t.split_whitespace().next().unwrap_or("").to_lowercase();
            let known = TAGS.iter().find(|(full, _)| {
                full.starts_with(&name) || name.strip_suffix('s').is_some_and(|n| n == *full)
            });
            if let (false, Some((_, found))) = (name.is_empty(), known) {
                tag = Some(*found);
                rest = t[t.find(char::is_whitespace).unwrap_or(t.len())..].trim();
            }
        }
        let mut phrase = Vec::new();
        fold(rest, &mut phrase);
        let words = phrase.split(|b| *b == b' ').filter(|w| !w.is_empty()).map(<[u8]>::to_vec).collect();
        let images_first = tag.is_none() && matches!(&phrase[..], b"image" | b"images");
        Query { phrase, words, tag, images_first }
    }

    pub fn is_empty(&self) -> bool {
        self.phrase.is_empty() && self.tag.is_none()
    }

    /// Nothing typed, or only a tag: `browse` can answer without reading any text.
    pub fn no_text(&self) -> bool {
        self.phrase.is_empty()
    }

    fn wants(&self, clip: &Clip) -> bool {
        match self.tag {
            None => true,
            Some(Tag::Only(kind)) => clip.kind == kind,
            Some(Tag::Pinned) => clip.pinned,
        }
    }

    /// The parts of `shown` to highlight, as byte ranges in order.
    pub fn marks(&self, shown: &str) -> Vec<Range<usize>> {
        let mut low = Vec::new();
        fold(shown, &mut low);
        let all = |needle: &[u8]| -> Vec<Range<usize>> {
            Finder::new(needle).find_iter(&low).take(64).map(|p| p..p + needle.len()).collect()
        };
        if self.phrase.is_empty() {
            return Vec::new();
        }
        let mut marks = all(&self.phrase);
        if marks.is_empty() {
            for word in &self.words {
                let found = all(word);
                if found.is_empty() {
                    marks.extend(fuzzy(word, &low).map(|f| f.marks(word, &low)).unwrap_or_default());
                } else {
                    marks.extend(found);
                }
            }
            marks.sort_by_key(|m| m.start);
            let mut end = 0;
            marks.retain(|m| {
                let keep = m.start >= end;
                if keep {
                    end = m.end;
                }
                keep
            });
            // Letters are compared byte by byte, so "cafe" can end halfway through the last letter of "café".
            for mark in &mut marks {
                mark.start = (0..=mark.start).rev().find(|i| shown.is_char_boundary(*i)).unwrap_or(0);
                mark.end = (mark.end..shown.len()).find(|i| shown.is_char_boundary(*i)).unwrap_or(shown.len());
            }
        }
        marks
    }
}

/// Lowercases without ever changing the byte length, so positions in the folded
/// text are positions in the original.
fn fold(text: &str, out: &mut Vec<u8>) {
    let space = |b: u8| if matches!(b, b'\r' | b'\n' | b'\t') { b' ' } else { b.to_ascii_lowercase() };
    if text.is_ascii() {
        out.extend(text.bytes().map(space));
        return;
    }
    let mut buf = [0; 4];
    for c in text.chars() {
        if c.is_ascii() {
            out.push(space(c as u8));
            continue;
        }
        let mut lower = c.to_lowercase();
        let low = match (lower.next(), lower.next()) {
            (Some(l), None) if l.len_utf8() == c.len_utf8() => l,
            _ => c,
        };
        out.extend_from_slice(low.encode_utf8(&mut buf).as_bytes());
    }
}

impl Corpus {
    pub fn load(log: &Path, clips: &[Clip]) -> io::Result<Corpus> {
        let file = File::open(log)?;
        let size = file.metadata()?.len();
        let wanted: usize = clips.iter().map(|c| c.text_len()).sum();
        let mut text = Vec::with_capacity(wanted + clips.len() * 12);
        let mut ends = Vec::with_capacity(clips.len());
        // Reading in pieces is as quick as reading the whole file, without needing room for all of it.
        const PIECE: usize = 1 << 18;
        let (mut piece, mut start) = (Vec::new(), 0);
        let mut one = Vec::new();
        for clip in clips {
            if clip.kind == Kind::Image {
                let (w, h) = clip.image_size();
                text.extend_from_slice(format!("{w}x{h}").as_bytes());
            } else {
                let (at, len) = (clip.text_at(), clip.text_len());
                if len < PIECE && at + len as u64 > start + piece.len() as u64 {
                    start = at;
                    piece.resize(PIECE.min((size - at.min(size)) as usize), 0);
                    file.read_all_at(&mut piece, at)?;
                }
                let inside = at.checked_sub(start).and_then(|from| piece.get(from as usize..from as usize + len));
                let bytes = match inside {
                    Some(bytes) => bytes,
                    // Clips that were used again sit further back in the file than their neighbours.
                    None => {
                        one.resize(len, 0);
                        file.read_all_at(&mut one, at)?;
                        &one[..]
                    }
                };
                fold(std::str::from_utf8(bytes).unwrap_or(""), &mut text);
            }
            ends.push(text.len());
            text.push(SEPARATOR);
        }
        Ok(Corpus { text, ends })
    }

    fn bounds(&self, clip: usize) -> Range<usize> {
        let start = if clip == 0 { 0 } else { self.ends[clip - 1] + 1 };
        start..self.ends[clip]
    }

    /// Best matches first. Loose matches are only looked for when the good ones
    /// leave space in a panel that shows `room` rows.
    pub fn search(&self, clips: &[Clip], query: &Query, room: usize) -> Vec<Hit> {
        if query.phrase.is_empty() {
            return browse(clips, query);
        }
        let mut groups: [Vec<Hit>; 3] = Default::default();
        for part in self.parallel(|range| self.scan(clips, query, range)) {
            for (group, found) in groups.iter_mut().zip(part) {
                group.extend(found);
            }
        }
        let mut hits = Vec::new();
        if query.images_first {
            let images = |(i, c): (usize, &Clip)| (c.kind == Kind::Image).then_some(Hit { clip: i as u32, at: 0 });
            hits.extend(clips.iter().enumerate().rev().filter_map(images));
        }
        for group in &groups {
            hits.extend(group.iter().rev());
        }
        if hits.len() < room {
            let mut loose: Vec<(usize, Hit)> =
                self.parallel(|range| self.scan_loose(clips, query, range)).into_iter().flatten().collect();
            loose.reverse();
            loose.sort_by_key(|(cost, _)| *cost);
            hits.extend(loose.into_iter().map(|(_, hit)| hit));
        }
        hits
    }

    /// Splits the Clips into runs of similar size, one per core, and works on them at once.
    fn parallel<T: Send>(&self, work: impl Fn(Range<usize>) -> T + Sync) -> Vec<T> {
        let count = self.ends.len();
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
        if self.text.len() < 1 << 20 || cores == 1 {
            return vec![work(0..count)];
        }
        let cut = |i: usize| self.ends.partition_point(|end| *end < self.text.len() / cores * i);
        std::thread::scope(|scope| {
            let work = &work;
            let threads: Vec<_> = (0..cores)
                .map(|i| {
                    let range = cut(i)..if i + 1 == cores { count } else { cut(i + 1) };
                    scope.spawn(move || work(range))
                })
                .collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        })
    }

    /// Three groups: the phrase at the start of a word, the phrase elsewhere, all the words.
    fn scan(&self, clips: &[Clip], query: &Query, range: Range<usize>) -> [Vec<Hit>; 3] {
        let mut groups: [Vec<Hit>; 3] = Default::default();
        if range.is_empty() {
            return groups;
        }
        let phrase = Finder::new(&query.phrase);
        self.each_clip_with(&phrase, range.clone(), |clip, first| {
            if !query.wants(&clips[clip]) {
                return;
            }
            let Range { start, end } = self.bounds(clip);
            let hit = |at: usize| Hit { clip: clip as u32, at: (at - start) as u32 };
            let mut at = first;
            loop {
                if at == start || !in_word(self.text[at - 1]) {
                    return groups[0].push(hit(at));
                }
                match phrase.find(&self.text[at + 1..end]) {
                    Some(next) => at += 1 + next,
                    None => return groups[1].push(hit(first)),
                }
            }
        });
        if query.words.len() > 1 {
            let longest = query.words.iter().max_by_key(|w| w.len()).unwrap();
            self.each_clip_with(&Finder::new(longest), range, |clip, first| {
                let bounds = self.bounds(clip);
                let text = &self.text[bounds.clone()];
                let all = query.words.iter().all(|w| memchr::memmem::find(text, w).is_some());
                if all && query.wants(&clips[clip]) && phrase.find(text).is_none() {
                    groups[2].push(Hit { clip: clip as u32, at: (first - bounds.start) as u32 });
                }
            });
        }
        groups
    }

    /// Calls `found` once for each Clip that contains the needle, with the first position.
    fn each_clip_with(&self, needle: &Finder, range: Range<usize>, mut found: impl FnMut(usize, usize)) {
        let last = self.ends[range.end - 1];
        let mut clip = range.start;
        let mut at = self.bounds(clip).start;
        while let Some(next) = needle.find(&self.text[at..last]) {
            let position = at + next;
            // Most searches jump over many Clips, so step first and then halve.
            clip += self.ends[clip..range.end].partition_point(|end| *end <= position);
            found(clip, position);
            at = self.ends[clip];
        }
    }

    fn scan_loose(&self, clips: &[Clip], query: &Query, range: Range<usize>) -> Vec<(usize, Hit)> {
        let mut hits = Vec::new();
        if !query.words.iter().any(|w| w.len() >= 3) {
            return hits;
        }
        for clip in range {
            if !query.wants(&clips[clip]) {
                continue;
            }
            let bounds = self.bounds(clip);
            let text = &self.text[bounds.start..bounds.end.min(bounds.start + FUZZY_REACH)];
            let mut cost = 0;
            let mut at = None;
            let mut loose = false;
            let all = query.words.iter().all(|word| {
                // Loose first: it rejects most Clips on the first letter of each word.
                if let Some(found) = fuzzy(word, text) {
                    cost += found.cost;
                    loose |= found.cost > 0;
                    at.get_or_insert(found.start);
                    return true;
                }
                match memchr::memmem::find(text, word) {
                    Some(p) => {
                        at.get_or_insert(p);
                        true
                    }
                    None => false,
                }
            });
            // Anything that also matches exactly is already in a better group.
            let exact = || query.words.iter().all(|w| memchr::memmem::find(&self.text[bounds.clone()], w).is_some());
            if all && loose && !exact() {
                hits.push((cost, Hit { clip: clip as u32, at: at.unwrap_or(0) as u32 }));
            }
        }
        hits
    }
}

/// With nothing typed, Pinned clips come first and then everything else, newest first.
pub fn browse(clips: &[Clip], query: &Query) -> Vec<Hit> {
    let pick = |pinned: bool| {
        let keep = move |(_, c): &(usize, &Clip)| c.pinned == pinned && query.wants(c);
        clips.iter().enumerate().rev().filter(keep).map(|(i, _)| Hit { clip: i as u32, at: 0 })
    };
    pick(true).chain(pick(false)).collect()
}

fn in_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte >= 0x80
}

struct Loose {
    start: usize,
    len: usize,
    /// How far from the typed word it is. 0 is an exact match.
    cost: usize,
    skipped: bool,
}

impl Loose {
    fn marks(&self, typed: &[u8], text: &[u8]) -> Vec<Range<usize>> {
        if !self.skipped {
            return vec![self.start..self.start + self.len];
        }
        let mut letters = typed.iter().peekable();
        let word = self.start..self.start + self.len;
        word.filter(|i| letters.next_if(|l| **l == text[*i]).is_some()).map(|i| i..i + 1).collect()
    }
}

/// The closest single word that has the typed letters in order with some skipped
/// ("gthb"), or that is one slip away ("githbu").
fn fuzzy(typed: &[u8], text: &[u8]) -> Option<Loose> {
    if typed.len() < 3 || !typed.is_ascii() {
        return None;
    }
    let mut best: Option<Loose> = None;
    let mut keep = |found: Loose| {
        if best.as_ref().is_none_or(|b| found.cost < b.cost) {
            best = Some(found);
        }
    };
    for start in memchr::memchr_iter(typed[0], text) {
        if start > 0 && in_word(text[start - 1]) {
            continue;
        }
        let len = text[start..].iter().take_while(|b| in_word(**b)).count();
        let word = &text[start..start + len];
        if word.starts_with(typed) {
            return Some(Loose { start, len: typed.len(), cost: 0, skipped: false });
        }
        if typed.len() > 3 {
            // A slip in the part typed so far also counts, so "invocie" finds "invoices".
            let lengths = [word.len(), typed.len(), typed.len() + 1, typed.len() - 1];
            if let Some(len) = lengths.into_iter().find(|n| *n <= word.len() && one_slip(typed, &word[..*n])) {
                keep(Loose { start, len, cost: 1 + (word.len() - len), skipped: false });
                continue;
            }
        }
        let mut letters = typed.iter().peekable();
        for b in word {
            letters.next_if(|l| *l == b);
        }
        if word.len() <= typed.len() * 2 && letters.peek().is_none() {
            keep(Loose { start, len: word.len(), cost: 1 + word.len() - typed.len(), skipped: true });
        }
    }
    best
}

/// One letter wrong, missing, extra, or two neighbours swapped.
fn one_slip(a: &[u8], b: &[u8]) -> bool {
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let front = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[front..], &b[front..]);
    let back = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[..a.len() - back], &b[..b.len() - back]);
    match (a.len(), b.len()) {
        (0 | 1, 0 | 1) => true,
        (2, 2) => a[0] == b[1] && a[1] == b[0],
        _ => false,
    }
}
