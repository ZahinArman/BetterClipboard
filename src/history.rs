//! The History: every Clip the user copied, kept in one folder.
//!
//! `history.bin` is only ever added to. Each change is one record with its own
//! checksum, so a crash can damage at most the record being written. Images sit
//! next to it, one file each. Memory holds 40 bytes per Clip and nothing else.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const LOG: &str = "history.bin";
const LOG_TEMP: &str = "history.new";
const IMAGES: &str = "images";
const MAGIC: &[u8; 8] = b"BCLIP\x01\r\n";
const MARKER: [u8; 4] = [0xBC, 0x1B, 0x0D, 0x0A];
/// Marker, payload length, payload checksum.
const HEAD: usize = 16;
/// Everything in an Add record before the text.
const ADD_HEAD: usize = 36;
/// One copy may take this much space as saved.
pub const CLIP_LIMIT: usize = 64 << 20;
const IMAGE_LIMIT: u64 = 1 << 30;
/// Texts longer than this get two lines in the list.
const ONE_LINE: usize = 34;

/// Ids start at 1.
const GONE: u32 = 0;

const ADD: u8 = 1;
const TOUCH: u8 = 2;
const PIN: u8 = 3;
const DELETE: u8 = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Kind {
    Text = 0,
    Image = 1,
    /// Paths, one per line.
    Files = 2,
}

/// How the formatted version of a text is stored.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Format {
    Plain = 0,
    Html = 1,
    Rtf = 2,
}

#[derive(Clone, Debug)]
pub struct Clip {
    hash: u64,
    /// Where the text starts in the log.
    at: u64,
    pub time: i64,
    pub id: u32,
    /// Bytes of text, or the size of the image file.
    size: u32,
    /// Bytes of formatting, or the image's width and height.
    extra: u32,
    pub kind: Kind,
    pub format: Format,
    pub pinned: bool,
    /// Needs two lines in the list.
    pub tall: bool,
}

impl Clip {
    pub fn text_at(&self) -> u64 {
        self.at
    }
    pub fn text_len(&self) -> usize {
        if self.kind == Kind::Image { 0 } else { self.size as usize }
    }
    pub fn image_size(&self) -> (u32, u32) {
        (self.extra >> 16, self.extra & 0xFFFF)
    }
    pub fn image_bytes(&self) -> u32 {
        if self.kind == Kind::Image { self.size } else { 0 }
    }
    fn body_len(&self) -> usize {
        if self.kind == Kind::Image { 0 } else { self.size as usize + self.extra as usize }
    }
}

pub struct History {
    folder: PathBuf,
    log: File,
    end: u64,
    /// Oldest first, so a new Clip is a push.
    clips: Vec<Clip>,
    next_id: u32,
    /// Bytes in the log that no longer matter.
    waste: u64,
    /// Deleted text is still in the log until it is rewritten.
    deleted: bool,
    image_limit: u64,
    /// Part of the log could not be read.
    damaged: bool,
    /// Only while the log is being read: where each id sits in `clips`, plus one. Looking ids up one by one
    /// would take seconds in a long, much used History.
    places: Vec<u32>,
}

impl History {
    /// Opens the History in `folder`, or starts one there.
    pub fn open(folder: &Path) -> io::Result<History> {
        let mut history = History::load(folder)?;
        // Deleted text is still there if the app was stopped before it could tidy up.
        if history.deleted || history.waste > 1 << 20 && history.waste > history.end / 2 {
            if history.rewrite().is_err() {
                // No room to tidy up is no reason to refuse to open.
                drop(history);
                return History::load(folder);
            }
        }
        Ok(history)
    }

    fn load(folder: &Path) -> io::Result<History> {
        fs::create_dir_all(folder.join(IMAGES))?;
        let mut history = History {
            folder: folder.to_path_buf(),
            log: open_log(&folder.join(LOG))?,
            end: 0,
            clips: Vec::new(),
            next_id: 1,
            waste: 0,
            deleted: false,
            image_limit: IMAGE_LIMIT,
            damaged: false,
            places: Vec::new(),
        };
        history.replay()?;
        history.sweep();
        // Left behind if the app stopped halfway through a rewrite.
        let _ = fs::remove_file(folder.join(LOG_TEMP));
        Ok(history)
    }

    pub fn exists(folder: &Path) -> bool {
        folder.join(LOG).is_file()
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }
    pub fn log_path(&self) -> PathBuf {
        self.folder.join(LOG)
    }
    /// Oldest first.
    pub fn clips(&self) -> &[Clip] {
        &self.clips
    }
    pub fn position(&self, id: u32) -> Option<usize> {
        if !self.places.is_empty() {
            return self.places.get(id as usize)?.checked_sub(1).map(|i| i as usize);
        }
        self.clips.iter().rposition(|c| c.id == id)
    }
    pub fn image_path(&self, id: u32) -> PathBuf {
        self.folder.join(IMAGES).join(format!("{id}.png"))
    }
    pub fn thumb_path(&self, id: u32) -> PathBuf {
        self.folder.join(IMAGES).join(format!("{id}.thumb"))
    }

    /// Up to `max` bytes of a Clip's text, starting near `from`.
    pub fn text(&self, clip: &Clip, from: usize, max: usize) -> io::Result<String> {
        let len = clip.text_len();
        let from = from.min(len);
        let mut bytes = vec![0; max.min(len - from)];
        self.log.read_all_at(&mut bytes, clip.at + from as u64)?;
        // Cutting at a byte count can split a letter. Drop the pieces.
        let start = bytes.iter().take(3).take_while(|b| **b & 0xC0 == 0x80).count();
        let bytes = &bytes[start..];
        Ok(match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(e) => String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned(),
        })
    }

    pub fn full_text(&self, clip: &Clip) -> io::Result<String> {
        self.text(clip, 0, usize::MAX)
    }

    pub fn formatting(&self, clip: &Clip) -> io::Result<Vec<u8>> {
        if clip.format == Format::Plain {
            return Ok(Vec::new());
        }
        let mut bytes = vec![0; clip.extra as usize];
        self.log.read_all_at(&mut bytes, clip.at + clip.size as u64)?;
        Ok(bytes)
    }

    /// Saves a text or a list of file paths. A Duplicate moves to the top instead.
    /// Returns None when the copy is over the limit.
    pub fn add_text(
        &mut self,
        kind: Kind,
        text: &str,
        format: Format,
        formatting: &[u8],
        time: i64,
    ) -> io::Result<Option<u32>> {
        if text.is_empty() || text.len() + formatting.len() > CLIP_LIMIT {
            return Ok(None);
        }
        let hash = fingerprint(kind as u64, text.as_bytes());
        let mut old = None;
        for i in (0..self.clips.len()).rev() {
            let clip = &self.clips[i];
            if clip.hash == hash && clip.kind == kind && self.full_text(clip)? == text {
                if clip.format == format && self.formatting(clip)? == formatting {
                    let id = clip.id;
                    self.touch(id, time)?;
                    return Ok(Some(id));
                }
                old = Some(i);
                break;
            }
        }
        // The same text with other formatting: one record both adds the new and drops the old.
        let (id, pinned) = match old {
            Some(i) => (self.clips[i].id, self.clips[i].pinned),
            None => (self.next_id, false),
        };
        let clip = Clip {
            hash,
            at: 0,
            time,
            id,
            size: text.len() as u32,
            extra: formatting.len() as u32,
            kind,
            format,
            pinned,
            tall: is_tall(text),
        };
        self.append_clip(clip, text.as_bytes(), formatting)?;
        Ok(Some(id))
    }

    /// Saves an image as PNG with a small version for the list.
    pub fn add_image(&mut self, png: &[u8], thumb: &[u8], size: (u32, u32), time: i64) -> io::Result<Option<u32>> {
        if png.is_empty() || png.len() > CLIP_LIMIT || size.0 > 0xFFFF || size.1 > 0xFFFF {
            return Ok(None);
        }
        let hash = fingerprint(Kind::Image as u64, png);
        for i in (0..self.clips.len()).rev() {
            let clip = &self.clips[i];
            let same = clip.hash == hash && clip.kind == Kind::Image && clip.size as usize == png.len();
            if same && fs::read(self.image_path(clip.id)).is_ok_and(|old| old == png) {
                let id = clip.id;
                self.touch(id, time)?;
                return Ok(Some(id));
            }
        }
        // shortcut: a crash between saving the image and logging it leaves one unused file behind.
        let id = self.next_id;
        let saved = write_synced(&self.image_path(id), png).and_then(|_| fs::write(self.thumb_path(id), thumb));
        let clip = Clip {
            hash,
            at: 0,
            time,
            id,
            size: png.len() as u32,
            extra: size.0 << 16 | size.1,
            kind: Kind::Image,
            format: Format::Plain,
            pinned: false,
            tall: false,
        };
        if let Err(e) = saved.and_then(|_| self.append_clip(clip, &[], &[])) {
            self.remove_image(id);
            return Err(e);
        }
        self.trim_images(id)?;
        Ok(Some(id))
    }

    /// Moves a Clip to the top.
    pub fn touch(&mut self, id: u32, time: i64) -> io::Result<()> {
        let mut change = vec![TOUCH];
        change.extend(id.to_le_bytes());
        change.extend(time.to_le_bytes());
        self.change(&change)
    }

    pub fn set_pinned(&mut self, id: u32, pinned: bool) -> io::Result<()> {
        let mut change = vec![PIN];
        change.extend(id.to_le_bytes());
        change.push(pinned as u8);
        self.change(&change)
    }

    pub fn delete(&mut self, id: u32) -> io::Result<()> {
        let mut change = vec![DELETE];
        change.extend(id.to_le_bytes());
        self.change(&change)?;
        self.remove_image(id);
        Ok(())
    }

    fn change(&mut self, change: &[u8]) -> io::Result<()> {
        self.append(&frame(change))?;
        self.apply(change, 0);
        Ok(())
    }

    /// Deletes everything except Pinned clips.
    pub fn clear(&mut self) -> io::Result<()> {
        let before = std::mem::take(&mut self.clips);
        self.clips = before.iter().filter(|c| c.pinned).cloned().collect();
        if let Err(e) = self.rewrite() {
            self.clips = before;
            return Err(e);
        }
        for clip in before.iter().filter(|c| !c.pinned && c.kind == Kind::Image) {
            self.remove_image(clip.id);
        }
        Ok(())
    }

    /// Makes deletions final by taking the deleted text out of the log.
    pub fn tidy(&mut self) -> io::Result<()> {
        if self.deleted { self.rewrite() } else { Ok(()) }
    }

    /// Moves everything to `folder`. The old copy goes only once the new one has been read back
    /// and `remember` has stored where it is.
    pub fn move_to(&mut self, folder: &Path, remember: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        if History::exists(folder) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        self.tidy()?;
        match self.copy_to(folder).and_then(|new| remember().map(|_| new)) {
            Ok(new) => {
                let old = std::mem::replace(self, new);
                old.destroy();
                Ok(())
            }
            Err(e) => {
                erase(folder);
                Err(e)
            }
        }
    }

    fn copy_to(&self, folder: &Path) -> io::Result<History> {
        let images = folder.join(IMAGES);
        fs::create_dir_all(&images)?;
        for clip in self.clips.iter().filter(|c| c.kind == Kind::Image) {
            // An image the user removed by hand is not a reason to refuse the move.
            if self.image_path(clip.id).try_exists()? {
                let to = images.join(format!("{}.png", clip.id));
                copy_synced(&self.image_path(clip.id), &to)?;
                if fingerprint(Kind::Image as u64, &fs::read(&to)?) != clip.hash {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let _ = fs::copy(self.thumb_path(clip.id), images.join(format!("{}.thumb", clip.id)));
            }
        }
        copy_synced(&self.log_path(), &folder.join(LOG_TEMP))?;
        fs::rename(folder.join(LOG_TEMP), folder.join(LOG))?;
        let new = History::open(folder)?;
        let key = |c: &Clip| (c.id, c.hash, c.time, c.pinned);
        if new.clips.iter().map(key).eq(self.clips.iter().map(key)) {
            Ok(new)
        } else {
            Err(io::ErrorKind::InvalidData.into())
        }
    }

    /// Closes the History and deletes it from disk.
    pub fn destroy(self) {
        let folder = self.folder.clone();
        drop(self);
        erase(&folder);
    }

    /// Reads the whole log. A damaged record is skipped, a half-written last one is cut off.
    fn replay(&mut self) -> io::Result<()> {
        let size = self.log.metadata()?.len();
        let have = (size as usize).min(8);
        let mut start = [0; 8];
        self.log.read_all_at(&mut start[..have], 0)?;
        if start[..have] != MAGIC[..have] {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a BetterClipboard history"));
        }
        self.end = 8;
        if have < 8 {
            self.log.write_all_at(MAGIC, 0)?;
            return self.log.sync_data();
        }
        let mut reader = BufReader::with_capacity(1 << 18, self.log.try_clone()?);
        let mut payload = Vec::new();
        self.places = vec![0];
        let mut at = 8;
        reader.seek(SeekFrom::Start(at))?;
        while at < size {
            if read_record(&mut reader, &mut payload, size - at)? {
                self.apply(&payload, at + HEAD as u64);
                at += (HEAD + payload.len()) as u64;
                self.end = at;
            } else {
                let Some(next) = find_marker(&self.log, at + 1, size)? else { break };
                self.waste += next - at;
                self.damaged = true;
                at = next;
                reader.seek(SeekFrom::Start(at))?;
            }
        }
        if self.end < size {
            self.log.set_len(self.end)?;
        }
        self.places = Vec::new();
        self.clips.retain(|c| c.id != GONE);
        self.clips.shrink_to_fit();
        Ok(())
    }

    /// Takes a Clip out of the list. While the log is being read it only leaves a gap, which is much quicker.
    fn take(&mut self, i: usize) -> Clip {
        if self.places.is_empty() {
            return self.clips.remove(i);
        }
        let clip = self.clips[i].clone();
        self.clips[i].id = GONE;
        self.places[clip.id as usize] = 0;
        clip
    }

    fn push(&mut self, clip: Clip) {
        if !self.places.is_empty() {
            let id = clip.id as usize;
            if self.places.len() <= id {
                self.places.resize(id + 1, 0);
            }
            self.places[id] = self.clips.len() as u32 + 1;
        } else if self.clips.len() == self.clips.capacity() {
            // Growing to twice the size would leave megabytes unused in a long History.
            self.clips.reserve_exact(self.clips.len() / 16 + 16);
        }
        self.clips.push(clip);
    }

    /// Applies one record to the list in memory. `at` is where the payload sits in the log.
    fn apply(&mut self, record: &[u8], at: u64) {
        let int = |i: usize| u32::from_le_bytes(record[i..i + 4].try_into().unwrap());
        let long = |i: usize| u64::from_le_bytes(record[i..i + 8].try_into().unwrap());
        if record.len() < 5 {
            return;
        }
        if record[0] == ADD && record.len() >= ADD_HEAD {
            let mut clip = Clip {
                kind: [Kind::Text, Kind::Image, Kind::Files][record[1].min(2) as usize],
                format: [Format::Plain, Format::Html, Format::Rtf][record[2].min(2) as usize],
                pinned: record[3] != 0,
                id: int(4),
                time: long(8) as i64,
                hash: long(16),
                size: int(24),
                extra: int(28),
                at: at + ADD_HEAD as u64,
                tall: false,
            };
            if record.len() != ADD_HEAD + clip.body_len() {
                return;
            }
            clip.tall = std::str::from_utf8(&record[ADD_HEAD..ADD_HEAD + clip.text_len()]).is_ok_and(is_tall);
            self.place(clip);
            return;
        }
        self.waste += (HEAD + record.len()) as u64;
        let Some(i) = self.position(int(1)) else { return };
        match record[0] {
            TOUCH if record.len() >= 13 => {
                let mut clip = self.take(i);
                clip.time = long(5) as i64;
                self.push(clip);
            }
            PIN if record.len() >= 6 => self.clips[i].pinned = record[5] != 0,
            DELETE => {
                let clip = self.take(i);
                self.waste += (HEAD + ADD_HEAD + clip.body_len()) as u64;
                // Pictures are files of their own, so the log holds nothing of them worth wiping.
                self.deleted |= clip.kind != Kind::Image;
            }
            _ => {}
        }
    }

    /// Puts a Clip on top, dropping the older version with the same id if there is one.
    fn place(&mut self, clip: Clip) {
        if clip.id < self.next_id
            && let Some(i) = self.position(clip.id)
        {
            let old = self.take(i);
            self.waste += (HEAD + ADD_HEAD + old.body_len()) as u64;
        }
        self.next_id = self.next_id.max(clip.id + 1);
        self.push(clip);
    }

    fn append_clip(&mut self, mut clip: Clip, text: &[u8], formatting: &[u8]) -> io::Result<()> {
        clip.at = self.append(&add_record(&clip, text, formatting))? + ADD_HEAD as u64;
        self.place(clip);
        Ok(())
    }

    /// Writes one record and waits until it is safely on disk. Returns where the payload starts.
    fn append(&mut self, record: &[u8]) -> io::Result<u64> {
        let written = self.log.write_all_at(record, self.end).and_then(|_| self.log.sync_data());
        if let Err(e) = written {
            let _ = self.log.set_len(self.end);
            return Err(e);
        }
        let at = self.end + HEAD as u64;
        self.end += record.len() as u64;
        Ok(at)
    }

    /// Writes a fresh log with only what still matters, then swaps it in.
    /// If this fails the History has to be opened again before it is used.
    fn rewrite(&mut self) -> io::Result<()> {
        let temp = self.folder.join(LOG_TEMP);
        let mut out = io::BufWriter::with_capacity(1 << 18, File::create(&temp)?);
        out.write_all(MAGIC)?;
        let mut end = 8;
        let mut clips = Vec::with_capacity(self.clips.len());
        let mut body = Vec::new();
        for clip in &self.clips {
            body.resize(clip.body_len(), 0);
            self.log.read_all_at(&mut body, clip.at)?;
            let record = add_record(clip, &body, &[]);
            out.write_all(&record)?;
            clips.push(Clip { at: end + (HEAD + ADD_HEAD) as u64, ..clip.clone() });
            end += record.len() as u64;
        }
        out.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        // Windows won't replace a file that is open, so let go of it for a moment.
        self.log = File::open("NUL")?;
        let swapped = fs::rename(&temp, self.log_path());
        // A virus scanner may be looking at the new file.
        let mut tries = 0;
        self.log = loop {
            match open_log(&self.log_path()) {
                Ok(log) => break log,
                Err(e) if tries == 20 => return Err(e),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(25)),
            }
            tries += 1;
        };
        swapped?;
        self.clips = clips;
        self.end = end;
        self.waste = 0;
        self.deleted = false;
        Ok(())
    }

    /// Deletes the oldest images once they take up too much space. Pinned ones don't count.
    fn trim_images(&mut self, newest: u32) -> io::Result<()> {
        let mut total: u64 = self.clips.iter().filter(|c| !c.pinned).map(|c| c.image_bytes() as u64).sum();
        while total > self.image_limit {
            let oldest = self.clips.iter().find(|c| c.kind == Kind::Image && !c.pinned && c.id != newest);
            let Some((id, size)) = oldest.map(|c| (c.id, c.size)) else { break };
            self.delete(id)?;
            total -= size as u64;
        }
        Ok(())
    }

    /// Removes pictures that no Clip uses: ones that were open in the preview when they were deleted, or
    /// left by a crash. Not after damage in the log, when a picture may be all that is left of a Clip.
    fn sweep(&self) {
        if self.damaged {
            return;
        }
        let mut used: Vec<u32> = self.clips.iter().filter(|c| c.kind == Kind::Image).map(|c| c.id).collect();
        used.sort_unstable();
        for path in our_images(&self.folder.join(IMAGES)) {
            let id = path.file_stem().and_then(|s| s.to_str()?.parse().ok());
            if id.is_some_and(|id| used.binary_search(&id).is_err()) {
                let _ = fs::remove_file(path);
            }
        }
    }

    fn remove_image(&self, id: u32) {
        let _ = fs::remove_file(self.image_path(id));
        let _ = fs::remove_file(self.thumb_path(id));
    }
}

/// Files in the images folder that carry a name this app gives.
fn our_images(images: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(images).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| {
        path.extension().is_some_and(|e| e == "png" || e == "thumb")
            && path.file_stem().is_some_and(|s| s.to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
    })
}

/// Deletes only the files this app made, then the folder if nothing else is in it.
fn erase(folder: &Path) {
    let images = folder.join(IMAGES);
    for path in our_images(&images) {
        let _ = fs::remove_file(path);
    }
    let _ = fs::remove_dir(images);
    let _ = fs::remove_file(folder.join(LOG));
    let _ = fs::remove_file(folder.join(LOG_TEMP));
    let _ = fs::remove_dir(folder);
}

/// Others may read the log but not write it, so two copies of the app can't mix their records.
fn open_log(path: &Path) -> io::Result<File> {
    const SHARE_READ: u32 = 1;
    OpenOptions::new().read(true).write(true).create(true).truncate(false).share_mode(SHARE_READ).open(path)
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_data()
}

fn copy_synced(from: &Path, to: &Path) -> io::Result<()> {
    fs::copy(from, to)?;
    OpenOptions::new().write(true).open(to)?.sync_all()
}

fn is_tall(text: &str) -> bool {
    let text = text.trim();
    text.len() > ONE_LINE || text.contains('\n')
}

fn add_record(clip: &Clip, text: &[u8], formatting: &[u8]) -> Vec<u8> {
    let mut record = Vec::with_capacity(HEAD + ADD_HEAD + text.len() + formatting.len());
    record.extend([0; HEAD]);
    record.extend([ADD, clip.kind as u8, clip.format as u8, clip.pinned as u8]);
    record.extend(clip.id.to_le_bytes());
    record.extend(clip.time.to_le_bytes());
    record.extend(clip.hash.to_le_bytes());
    record.extend(clip.size.to_le_bytes());
    record.extend(clip.extra.to_le_bytes());
    record.extend([0; 4]);
    record.extend(text);
    record.extend(formatting);
    seal(record)
}

fn frame(payload: &[u8]) -> Vec<u8> {
    let mut record = vec![0; HEAD];
    record.extend(payload);
    seal(record)
}

/// Fills in the space left at the start of a record.
fn seal(mut record: Vec<u8>) -> Vec<u8> {
    let (head, payload) = record.split_at_mut(HEAD);
    head[..4].copy_from_slice(&MARKER);
    head[4..8].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    head[8..].copy_from_slice(&fingerprint(0, payload).to_le_bytes());
    record
}

/// Reads one record into `payload`. False means it is damaged or cut short.
fn read_record(reader: &mut impl Read, payload: &mut Vec<u8>, left: u64) -> io::Result<bool> {
    let mut head = [0; HEAD];
    if left < HEAD as u64 {
        return Ok(false);
    }
    reader.read_exact(&mut head)?;
    let len = u32::from_le_bytes(head[4..8].try_into().unwrap()) as usize;
    if head[..4] != MARKER || len > CLIP_LIMIT + ADD_HEAD || (HEAD + len) as u64 > left {
        return Ok(false);
    }
    payload.resize(len, 0);
    reader.read_exact(payload)?;
    Ok(fingerprint(0, payload) == u64::from_le_bytes(head[8..].try_into().unwrap()))
}

fn find_marker(log: &File, from: u64, size: u64) -> io::Result<Option<u64>> {
    let mut chunk = vec![0; 1 << 16];
    let mut at = from;
    while at + 4 <= size {
        let len = chunk.len().min((size - at) as usize);
        log.read_all_at(&mut chunk[..len], at)?;
        if let Some(i) = memchr::memmem::find(&chunk[..len], &MARKER) {
            return Ok(Some(at + i as u64));
        }
        // Step back a little in case the marker sits across two chunks.
        at += (len - 3) as u64;
    }
    Ok(None)
}

/// A fast 64-bit hash. It only narrows the search, equal content is always compared as well.
fn fingerprint(seed: u64, bytes: &[u8]) -> u64 {
    let mix = |a: u64, b: u64| {
        let wide = a as u128 * b as u128;
        wide as u64 ^ (wide >> 64) as u64
    };
    let mut hash = mix(seed ^ 0x9E37_79B9_7F4A_7C15, bytes.len() as u64 ^ 0xD6E8_FEB8_6659_FD93);
    let mut words = bytes.chunks_exact(8);
    for word in &mut words {
        hash = mix(hash ^ u64::from_le_bytes(word.try_into().unwrap()), 0xA076_1D64_78BD_642F);
    }
    let mut last = [0; 8];
    last[..words.remainder().len()].copy_from_slice(words.remainder());
    mix(hash ^ u64::from_le_bytes(last), 0xE703_7ED1_A0B4_28DB)
}

pub trait At {
    fn read_all_at(&self, bytes: &mut [u8], at: u64) -> io::Result<()>;
    fn write_all_at(&self, bytes: &[u8], at: u64) -> io::Result<()>;
}

impl At for File {
    fn read_all_at(&self, mut bytes: &mut [u8], mut at: u64) -> io::Result<()> {
        while !bytes.is_empty() {
            let n = self.seek_read(bytes, at)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            bytes = &mut bytes[n..];
            at += n as u64;
        }
        Ok(())
    }
    fn write_all_at(&self, mut bytes: &[u8], mut at: u64) -> io::Result<()> {
        while !bytes.is_empty() {
            let n = self.seek_write(bytes, at)?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            bytes = &bytes[n..];
            at += n as u64;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
