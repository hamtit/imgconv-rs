use mozjpeg::{Decompress, Format, Marker};

use super::Decoded;
use crate::color;
use crate::error::{Error, Result};
use crate::image::{Image, expand_gray};
use crate::stream::StreamResizer;

/// Scanlines read per call when streaming.
const CHUNK_ROWS: usize = 16;

/// Read an RGB or gray JPEG scanline chunk by scanline chunk, shrinking to
/// `target` as rows arrive. Grayscale is resized at 1 byte/pixel and expanded
/// to RGB once at the target size.
fn read_streamed<R: std::io::BufRead>(
    mut d: mozjpeg::decompress::DecompressStarted<R>,
    target: (u32, u32),
    gray: bool,
) -> Result<Image> {
    let (w, h) = (d.width(), d.height());
    let comps: u8 = if gray { 1 } else { 3 };
    let row_bytes = w * comps as usize;
    let mut stream = StreamResizer::new(w as u32, h as u32, target.0, target.1, comps)?;
    let mut chunk = vec![0u8; row_bytes * CHUNK_ROWS];
    let mut done = 0;
    while done < h {
        let n = CHUNK_ROWS.min(h - done);
        let rows = d.read_scanlines_into(&mut chunk[..row_bytes * n])?;
        if rows.len() != row_bytes * n {
            return Err(truncated());
        }
        for row in rows.chunks_exact(row_bytes) {
            stream.push_row(row)?;
        }
        done += n;
    }
    d.finish()?;
    let data = stream.finish()?;
    let data = if gray { expand_gray(&data, false) } else { data };
    Ok(Image::new(target.0, target.1, 3, data))
}

/// Read a CMYK JPEG in chunks, converting each chunk to RGB and feeding it
/// directly into `StreamResizer` so the full-size image never exists in memory.
fn read_cmyk_streamed<R: std::io::BufRead>(
    mut d: mozjpeg::decompress::DecompressStarted<R>,
    target: (u32, u32),
    icc: Option<&[u8]>,
    inverted: bool,
) -> Result<Image> {
    let (w, h) = (d.width(), d.height());
    let conv = color::CmykConverter::new(icc, inverted);
    let mut stream = StreamResizer::new(w as u32, h as u32, target.0, target.1, 3)?;
    let mut cmyk_chunk = vec![0u8; w * 4 * CHUNK_ROWS];
    let mut rgb_chunk = vec![0u8; w * 3 * CHUNK_ROWS];
    let mut done = 0;
    while done < h {
        let n = CHUNK_ROWS.min(h - done);
        if d.read_scanlines_into(&mut cmyk_chunk[..w * 4 * n])?.len() != w * 4 * n {
            return Err(truncated());
        }
        let rgb_slice = &mut rgb_chunk[..n * w * 3];
        conv.convert_chunk(&mut cmyk_chunk[..n * w * 4], rgb_slice);
        for row in rgb_slice.chunks_exact(w * 3) {
            stream.push_row(row)?;
        }
        done += n;
    }
    d.finish()?;
    Ok(Image::new(target.0, target.1, 3, stream.finish()?))
}

fn truncated() -> Error {
    Error::InvalidImage("Truncated JPEG".into())
}

/// True when the (already DCT-shrunk) `w x h` image should be shrunk further.
fn needs_stream(target: Option<(u32, u32)>, w: usize, h: usize) -> Option<(u32, u32)> {
    target.filter(|&(tw, th)| (tw as usize) <= w && (th as usize) <= h && (tw as usize, th as usize) != (w, h))
}

/// Prefix of the message mozjpeg unwinds with when libjpeg reports a fatal error.
const LIBJPEG_FATAL: &str = "libjpeg fatal error: ";

/// Decode a JPEG, shrinking by `shrink` (1, 2, 4 or 8) in the DCT domain and
/// then, when `target` is smaller than the result, row by row while decoding.
///
/// libjpeg reports fatal errors (a corrupt or unsupported file) by unwinding
/// through mozjpeg; those become [`Error::Decode`]. Any other panic is passed
/// on (the pipeline reports it as [`Error::Internal`]).
pub fn decode(buf: &[u8], shrink: u32, target: Option<(u32, u32)>) -> Result<Decoded> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decode_unguarded(buf, shrink, target))) {
        Ok(r) => r,
        Err(p) => match p.downcast_ref::<String>() {
            Some(msg) if msg.starts_with(LIBJPEG_FATAL) => Err(Error::Decode(msg.clone())),
            _ => std::panic::resume_unwind(p),
        },
    }
}

fn decode_unguarded(buf: &[u8], shrink: u32, target: Option<(u32, u32)>) -> Result<Decoded> {
    let markers = [Marker::APP(1), Marker::APP(2), Marker::APP(14)];
    let mut dec = Decompress::with_markers(&markers).from_mem(buf)?;
    if shrink > 1 {
        dec.scale((8 / shrink) as u8);
    }

    let mut orientation = 1;
    let mut icc_chunks: Vec<(u8, &[u8])> = Vec::new();
    let mut adobe = false;
    for m in dec.markers() {
        match m.marker {
            Marker::APP(1) if m.data.starts_with(b"Exif\0\0") => {
                orientation = crate::orient::exif_orientation(&m.data[6..]).unwrap_or(1);
            }
            Marker::APP(2) if m.data.len() > 14 && m.data.starts_with(b"ICC_PROFILE\0") => {
                icc_chunks.push((m.data[12], &m.data[14..]));
            }
            Marker::APP(14) if m.data.starts_with(b"Adobe") => adobe = true,
            _ => {}
        }
    }
    icc_chunks.sort_by_key(|c| c.0);
    let icc: Option<Vec<u8>> =
        (!icc_chunks.is_empty()).then(|| icc_chunks.iter().flat_map(|c| c.1.iter().copied()).collect());

    let image = match dec.image()? {
        Format::RGB(mut d) => {
            if let Some(t) = needs_stream(target, d.width(), d.height()) {
                let image = read_streamed(d, t, false)?;
                return Ok(Decoded { image, icc, orientation });
            }
            let (w, h) = (d.width() as u32, d.height() as u32);
            let data = d.read_scanlines::<u8>()?;
            d.finish()?;
            Image::new(w, h, 3, data)
        }
        Format::Gray(mut d) => {
            if let Some(t) = needs_stream(target, d.width(), d.height()) {
                let image = read_streamed(d, t, true)?;
                return Ok(Decoded { image, icc, orientation });
            }
            let (w, h) = (d.width() as u32, d.height() as u32);
            let data = d.read_scanlines::<u8>()?;
            d.finish()?;
            Image::new(w, h, 3, expand_gray(&data, false))
        }
        Format::CMYK(mut d) => {
            if let Some(t) = needs_stream(target, d.width(), d.height()) {
                let image = read_cmyk_streamed(d, t, icc.as_deref(), adobe)?;
                return Ok(Decoded { image, icc: None, orientation });
            }
            let (w, h) = (d.width() as u32, d.height() as u32);
            let data = d.read_scanlines::<u8>()?;
            d.finish()?;
            if data.len() != w as usize * h as usize * 4 {
                return Err(truncated());
            }
            let img = color::cmyk_to_rgb(data, w, h, icc.as_deref(), adobe);
            return Ok(Decoded { image: img, icc: None, orientation });
        }
    };
    if image.data.len() != image.width as usize * image.height as usize * 3 {
        return Err(truncated());
    }
    Ok(Decoded { image, icc, orientation })
}
