//! SVG rasterization with resvg. Text is not rendered (no font database).
//! `<image>` references are never resolved: neither files (an untrusted SVG
//! must not read the server's disk) nor data URLs (an embedded raster would
//! be decoded at full size, bypassing the pixel limit checked on the SVG).

use resvg::tiny_skia;
use resvg::usvg;

use crate::error::{Error, Result};
use crate::image::Image;

pub(crate) fn parse(buf: &[u8]) -> Result<usvg::Tree> {
    let options = usvg::Options {
        resources_dir: None,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    };
    usvg::Tree::from_data(buf, &options).map_err(|e| Error::InvalidImage(format!("Invalid SVG: {e}")))
}

pub(crate) fn tree_size(tree: &usvg::Tree) -> (u32, u32) {
    let size = tree.size();
    (size.width().ceil().max(1.0) as u32, size.height().ceil().max(1.0) as u32)
}

/// Intrinsic size in pixels (rounded up, at least 1).
pub fn probe(buf: &[u8]) -> Result<(u32, u32)> {
    Ok(tree_size(&parse(buf)?))
}

const UNPREMUL_RCP: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut a = 1u64;
    while a < 255 {
        t[a as usize] = (255u64 << 24).div_ceil(a) as u32;
        a += 1;
    }
    t
};

#[inline(always)]
fn unpremul_chan(c: u8, rcp: u64) -> u8 {
    (((u64::from(c) * rcp + (1 << 23)) >> 24).min(255)) as u8
}

/// Render a parsed tree at `size` (the intrinsic size when None).
pub(crate) fn render(tree: &usvg::Tree, size: Option<(u32, u32)>) -> Result<Image> {
    let intrinsic = tree.size();
    let (w, h) = size.unwrap_or_else(|| tree_size(tree));
    let mut pixmap =
        tiny_skia::Pixmap::new(w, h).ok_or_else(|| Error::InvalidImage("Invalid SVG dimensions".into()))?;
    let transform = tiny_skia::Transform::from_scale(w as f32 / intrinsic.width(), h as f32 / intrinsic.height());
    resvg::render(tree, transform, &mut pixmap.as_mut());
    let mut data = pixmap.take();
    // tiny-skia stores premultiplied RGBA.
    for p in data.as_chunks_mut::<4>().0 {
        let a = p[3];
        if a > 0 && a < 255 {
            let rcp = u64::from(UNPREMUL_RCP[usize::from(a)]);
            p[0] = unpremul_chan(p[0], rcp);
            p[1] = unpremul_chan(p[1], rcp);
            p[2] = unpremul_chan(p[2], rcp);
        }
    }
    Ok(Image::new(w, h, 4, data))
}

/// Render at `size` (the intrinsic size when None). Vector input is rendered
/// directly at the target size instead of being resized afterwards.
pub fn decode(buf: &[u8], size: Option<(u32, u32)>) -> Result<Image> {
    let tree = parse(buf)?;
    render(&tree, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpremul_lut_matches_exact_division() {
        for a in 1..255u32 {
            let rcp = u64::from(UNPREMUL_RCP[a as usize]);
            for c in 0..=255u32 {
                let want = ((c * 255 + a / 2) / a).min(255) as u8;
                let got = unpremul_chan(c as u8, rcp);
                assert_eq!(got, want, "mismatch at a={a}, c={c}");
            }
        }
    }
}
