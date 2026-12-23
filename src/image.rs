//! Reading and writing pictures, using the image support built into Windows.

use crate::draw::Pixels;
use std::path::Path;
use windows::Win32::Foundation::{E_FAIL, GENERIC_READ};
use windows::Win32::Graphics::Gdi::{HBITMAP, HPALETTE};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{GUID, Interface, Result};

/// Twice the size shown in the list, so it stays sharp at 200% scaling.
const THUMB: (u32, u32) = (256, 144);

/// A picture taken from the clipboard, not yet saved.
pub enum Raw {
    Png(Vec<u8>),
    Bitmap(IWICBitmap),
}

// Windows' image objects may be used from any thread.
unsafe impl Send for Raw {}

pub struct Saved {
    pub png: Vec<u8>,
    pub thumb: Vec<u8>,
    pub size: (u32, u32),
}

fn factory() -> Result<IWICImagingFactory> {
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

/// Copies a bitmap out of the clipboard. Must run while the clipboard is open.
pub fn from_handle(bitmap: HBITMAP) -> Result<Raw> {
    unsafe { Ok(Raw::Bitmap(factory()?.CreateBitmapFromHBITMAP(bitmap, HPALETTE::default(), WICBitmapIgnoreAlpha)?)) }
}

/// Turns a copied picture into what gets saved. Slow enough to belong on its own thread.
pub fn prepare(raw: Raw) -> Result<Saved> {
    let factory = factory()?;
    let (png, source): (Option<Vec<u8>>, IWICBitmapSource) = match raw {
        Raw::Png(bytes) => {
            let frame = decode(&factory, &bytes)?;
            (Some(bytes), frame)
        }
        Raw::Bitmap(bitmap) => (None, bitmap.cast()?),
    };
    let size = size_of(&source)?;
    let png = match png {
        Some(png) => png,
        // Pictures without a PNG version have no see-through parts, so three bytes a pixel is enough.
        None => encode(&factory, &source, &GUID_WICPixelFormat24bppBGR)?,
    };
    let thumb = encode(&factory, &shrink(&factory, &source, THUMB)?, &GUID_WICPixelFormat32bppBGRA)?;
    Ok(Saved { png, thumb, size })
}

/// Reads a picture file, shrunk to fit if it is larger.
pub fn load(path: &Path, fit: (u32, u32)) -> Result<Pixels> {
    let factory = factory()?;
    let name = crate::draw::wide(&path.to_string_lossy());
    let source: IWICBitmapSource = unsafe {
        factory.CreateDecoderFromFilename(&name, None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?.GetFrame(0)?.cast()?
    };
    pixels(&shrink(&factory, &source, fit)?, &GUID_WICPixelFormat32bppPBGRA)
}

/// The picture as an uncompressed bitmap, for programs that don't take PNG. See-through parts become white.
pub fn to_dib(png: &[u8]) -> Result<Vec<u8>> {
    let factory = factory()?;
    let Pixels { w, h, mut data } = pixels(&decode(&factory, png)?, &GUID_WICPixelFormat32bppPBGRA)?;
    for p in data.chunks_exact_mut(4) {
        let white = 255 - p[3];
        for c in &mut p[..3] {
            *c = c.saturating_add(white);
        }
        p[3] = 255;
    }
    let mut dib = Vec::with_capacity(40 + data.len());
    dib.extend(40u32.to_le_bytes());
    dib.extend((w as i32).to_le_bytes());
    dib.extend((h as i32).to_le_bytes());
    dib.extend(1u16.to_le_bytes());
    dib.extend(32u16.to_le_bytes());
    dib.extend([0; 4]);
    dib.extend((data.len() as u32).to_le_bytes());
    dib.extend([0; 16]);
    // Bitmaps start with the bottom row.
    for row in data.chunks_exact(w as usize * 4).rev() {
        dib.extend(row);
    }
    Ok(dib)
}

#[cfg(debug_assertions)]
pub fn blank(w: u32, h: u32) -> Result<IWICBitmap> {
    unsafe { factory()?.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad) }
}

#[cfg(debug_assertions)]
pub fn png_of(bitmap: &IWICBitmap) -> Result<Vec<u8>> {
    encode(&factory()?, &bitmap.cast()?, &GUID_WICPixelFormat24bppBGR)
}

fn decode(factory: &IWICImagingFactory, bytes: &[u8]) -> Result<IWICBitmapSource> {
    unsafe {
        let stream = SHCreateMemStream(Some(bytes)).ok_or(E_FAIL)?;
        factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?
            .GetFrame(0)?
            .cast()
    }
}

fn size_of(source: &IWICBitmapSource) -> Result<(u32, u32)> {
    let (mut w, mut h) = (0, 0);
    unsafe { source.GetSize(&mut w, &mut h)? };
    if w == 0 || h == 0 { Err(E_FAIL.into()) } else { Ok((w, h)) }
}

fn shrink(factory: &IWICImagingFactory, source: &IWICBitmapSource, fit: (u32, u32)) -> Result<IWICBitmapSource> {
    let (w, h) = size_of(source)?;
    let scale = (fit.0 as f64 / w as f64).min(fit.1 as f64 / h as f64);
    if scale >= 1.0 {
        return Ok(source.clone());
    }
    let small = |v: u32| ((v as f64 * scale).round() as u32).max(1);
    unsafe {
        // Scaling needs see-through parts multiplied in, or edges pick up stray colours.
        let source = WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, source)?;
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&source, small(w), small(h), WICBitmapInterpolationModeFant)?;
        scaler.cast()
    }
}

fn pixels(source: &IWICBitmapSource, format: &GUID) -> Result<Pixels> {
    let (w, h) = size_of(source)?;
    let len = (w as usize * h as usize).checked_mul(4).filter(|n| *n < 1 << 30).ok_or(E_FAIL)?;
    let mut data = vec![0; len];
    unsafe { WICConvertBitmapSource(format, source)?.CopyPixels(std::ptr::null(), w * 4, &mut data)? };
    Ok(Pixels { w, h, data })
}

fn encode(factory: &IWICImagingFactory, source: &IWICBitmapSource, format: &GUID) -> Result<Vec<u8>> {
    unsafe {
        let source = WICConvertBitmapSource(format, source)?;
        let (w, h) = size_of(&source)?;
        let stream = SHCreateMemStream(None).ok_or(E_FAIL)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or(E_FAIL)?;
        frame.Initialize(None)?;
        frame.SetSize(w, h)?;
        let mut wanted = *format;
        frame.SetPixelFormat(&mut wanted)?;
        frame.WriteSource(&source, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()?;
        let mut end = 0;
        stream.Seek(0, STREAM_SEEK_END, Some(&mut end))?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut bytes = vec![0; end as usize];
        let mut read = 0;
        stream.Read(bytes.as_mut_ptr().cast(), end as u32, Some(&mut read)).ok()?;
        bytes.truncate(read as usize);
        Ok(bytes)
    }
}
