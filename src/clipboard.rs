//! Reading copies from the Windows clipboard, and putting Clips back on it.

use crate::history::{CLIP_LIMIT, Format, Kind};
use crate::image::{self, Raw};
use std::time::Duration;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::HBITMAP;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::core::{Error, PCWSTR, Result, w};

const CF_BITMAP: u32 = 2;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;

pub enum Copied {
    Text { kind: Kind, text: String, format: Format, formatting: Vec<u8> },
    Image(Raw),
    TooBig,
    /// A Private copy, an empty clipboard, or something this app doesn't keep.
    Nothing,
}

/// What to put on the clipboard.
pub enum Put<'a> {
    Text { text: &'a str, format: Format, formatting: &'a [u8] },
    Image { png: &'a [u8] },
    Files { paths: &'a str },
}

struct Open;

impl Open {
    fn new(owner: HWND) -> Result<Open> {
        unsafe { OpenClipboard(Some(owner)).map(|_| Open) }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

fn named(name: PCWSTR) -> u32 {
    unsafe { RegisterClipboardFormatW(name) }
}
fn html() -> u32 {
    named(w!("HTML Format"))
}
fn rtf() -> u32 {
    named(w!("Rich Text Format"))
}
fn png() -> u32 {
    named(w!("PNG"))
}
fn in_windows_history() -> u32 {
    named(w!("CanIncludeInClipboardHistory"))
}

fn has(format: u32) -> bool {
    unsafe { IsClipboardFormatAvailable(format).is_ok() }
}

/// Copies out the data in one format. None if it isn't there, Err with the size if it is too big.
fn bytes(format: u32) -> std::result::Result<Option<Vec<u8>>, usize> {
    unsafe {
        let Ok(handle) = GetClipboardData(format) else { return Ok(None) };
        let memory = HGLOBAL(handle.0);
        let size = GlobalSize(memory);
        // Text takes at most twice its saved size here, so this never rejects something that would fit.
        if size > CLIP_LIMIT * 2 + 2 {
            return Err(size);
        }
        let start = GlobalLock(memory) as *const u8;
        if start.is_null() {
            return Ok(None);
        }
        let copy = std::slice::from_raw_parts(start, size).to_vec();
        let _ = GlobalUnlock(memory);
        Ok(Some(copy))
    }
}

/// Apps mark copies that must not be remembered, such as passwords.
fn is_private() -> bool {
    // If the mark is there but can't be read, assume the worst.
    let allowed = |b: Vec<u8>| b.len() >= 4 && b[..4] != [0; 4];
    has(named(w!("ExcludeClipboardContentFromMonitorProcessing")))
        || has(named(w!("Clipboard Viewer Ignore")))
        || has(in_windows_history()) && !bytes(in_windows_history()).ok().flatten().is_some_and(allowed)
}

/// Fails if another app has the clipboard open right now. Try again a moment later.
pub fn read(owner: HWND) -> Result<Copied> {
    let _open = Open::new(owner)?;
    if is_private() {
        return Ok(Copied::Nothing);
    }
    let picture = has(png()) || has(CF_BITMAP);
    if has(CF_HDROP) && !picture {
        let text = files().join("\n");
        if text.is_empty() {
            return Ok(Copied::Nothing);
        }
        let copied = Copied::Text { kind: Kind::Files, text, format: Format::Plain, formatting: Vec::new() };
        return Ok(copied);
    }
    if has(CF_UNICODETEXT) {
        let Ok(raw) = bytes(CF_UNICODETEXT) else { return Ok(Copied::TooBig) };
        let units = raw.as_deref().unwrap_or(&[]).chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        let text: String =
            char::decode_utf16(units.take_while(|u| *u != 0)).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
        if !text.trim().is_empty() {
            let (format, formatting) = formatting(text.len());
            return Ok(Copied::Text { kind: Kind::Text, text, format, formatting });
        }
    }
    if !picture {
        return Ok(Copied::Nothing);
    }
    match bytes(png()) {
        Ok(Some(mut png)) if png.starts_with(b"\x89PNG") => {
            // Windows may hand over more memory than the picture fills. The extra bytes would make the same
            // picture look new every time.
            if let Some(end) = memchr::memmem::rfind(&png, b"IEND") {
                png.truncate(end + 8);
            }
            return Ok(Copied::Image(Raw::Png(png)));
        }
        Err(_) => return Ok(Copied::TooBig),
        _ => {}
    }
    unsafe {
        let Ok(handle) = GetClipboardData(CF_BITMAP) else { return Ok(Copied::Nothing) };
        Ok(image::from_handle(HBITMAP(handle.0)).map_or(Copied::Nothing, Copied::Image))
    }
}

/// The formatted version of the text on the clipboard. One is enough: HTML if there is any, else RTF.
fn formatting(text_len: usize) -> (Format, Vec<u8>) {
    for (format, id) in [(Format::Html, html()), (Format::Rtf, rtf())] {
        if let Ok(Some(mut data)) = bytes(id) {
            data.truncate(data.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1));
            // Keep the text on its own rather than lose the whole copy to oversized formatting.
            if !data.is_empty() && text_len + data.len() <= CLIP_LIMIT {
                return (format, data);
            }
        }
    }
    (Format::Plain, Vec::new())
}

fn files() -> Vec<String> {
    unsafe {
        let Ok(handle) = GetClipboardData(CF_HDROP) else { return Vec::new() };
        let drop = HDROP(handle.0);
        let count = DragQueryFileW(drop, u32::MAX, None);
        (0..count)
            .map(|i| {
                let mut name = vec![0; DragQueryFileW(drop, i, None) as usize + 1];
                let len = DragQueryFileW(drop, i, Some(&mut name)) as usize;
                String::from_utf16_lossy(&name[..len])
            })
            .collect()
    }
}

/// Puts a Clip on the clipboard, ready to paste.
pub fn write(owner: HWND, what: Put) -> Result<()> {
    // Decode before opening, so other apps never wait for us.
    let dib = match &what {
        Put::Image { png } => Some(image::to_dib(png)?),
        _ => None,
    };
    let mut tries = 0;
    let _open = loop {
        match Open::new(owner) {
            Ok(open) => break open,
            Err(e) if tries == 10 => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
        tries += 1;
    };
    unsafe { EmptyClipboard()? };
    match what {
        Put::Text { text, format, formatting } => {
            let wide: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
            set(CF_UNICODETEXT, &[&wide])?;
            match format {
                Format::Html => set(html(), &[formatting, &[0]])?,
                Format::Rtf => set(rtf(), &[formatting, &[0]])?,
                Format::Plain => {}
            }
        }
        Put::Image { png: bytes } => {
            set(png(), &[bytes])?;
            set(CF_DIB, &[&dib.unwrap_or_default()])?;
        }
        Put::Files { paths } => {
            // A small header, then the paths, each ending in a zero, then one more zero.
            let mut drop = Vec::from(20u32.to_le_bytes());
            drop.extend([0; 12]);
            drop.extend(1u32.to_le_bytes());
            for path in paths.lines() {
                drop.extend(path.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
            }
            drop.extend([0; 2]);
            set(CF_HDROP, &[&drop])?;
            // Copy, never move.
            set(named(w!("Preferred DropEffect")), &[&1u32.to_le_bytes()])?;
        }
    }
    // Keeps old Clips out of the Windows history for anyone who still uses it.
    set(in_windows_history(), &[&[0; 4]])
}

fn set(format: u32, parts: &[&[u8]]) -> Result<()> {
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, parts.iter().map(|p| p.len()).sum())?;
        let mut to = GlobalLock(memory) as *mut u8;
        if to.is_null() {
            let error = Error::from_thread();
            let _ = GlobalFree(Some(memory));
            return Err(error);
        }
        for part in parts {
            std::ptr::copy_nonoverlapping(part.as_ptr(), to, part.len());
            to = to.add(part.len());
        }
        let _ = GlobalUnlock(memory);
        // Windows owns the memory from here, unless this fails.
        SetClipboardData(format, Some(HANDLE(memory.0))).map(drop).inspect_err(|_| {
            let _ = GlobalFree(Some(memory));
        })
    }
}
