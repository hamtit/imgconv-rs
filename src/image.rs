/// 8-bit sRGB pixels, interleaved, without row padding. `channels` is 3 (RGB)
/// or 4 (RGBA, straight / non-premultiplied alpha).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub channels: u8,
    pub data: Vec<u8>,
}

impl Image {
    pub fn new(width: u32, height: u32, channels: u8, data: Vec<u8>) -> Self {
        debug_assert!(channels == 3 || channels == 4);
        debug_assert_eq!(data.len(), width as usize * height as usize * channels as usize);
        Image { width, height, channels, data }
    }

    pub fn has_alpha(&self) -> bool {
        self.channels == 4
    }

    pub fn stride(&self) -> usize {
        self.width as usize * self.channels as usize
    }

    /// Drop an alpha channel that is fully opaque, so encoders can skip it.
    pub fn drop_opaque_alpha(&mut self) {
        if self.channels != 4 || !is_opaque_rgba(&self.data) {
            return;
        }
        let pixels = self.width as usize * self.height as usize;
        let blocks = pixels / 4;
        for b in 0..blocks {
            let s = b * 16;
            let d = b * 12;
            let src: [u8; 16] = self.data[s..s + 16].try_into().unwrap();
            let packed: [u8; 12] =
                [src[0], src[1], src[2], src[4], src[5], src[6], src[8], src[9], src[10], src[12], src[13], src[14]];
            self.data[d..d + 12].copy_from_slice(&packed);
        }
        for i in (blocks * 4)..pixels {
            let (s, d) = (i * 4, i * 3);
            let px = [self.data[s], self.data[s + 1], self.data[s + 2]];
            self.data[d..d + 3].copy_from_slice(&px);
        }
        self.data.truncate(pixels * 3);
        self.channels = 3;
    }

    pub fn view(&self) -> ImageView<'_> {
        ImageView { width: self.width, height: self.height, channels: self.channels, data: &self.data }
    }

    /// Return an RGBA copy (alpha 255 when the image has none).
    pub fn to_rgba(&self) -> Vec<u8> {
        if self.channels == 4 {
            return self.data.clone();
        }
        rgb_to_rgba_vec(&self.data)
    }
}

/// Borrowed pixels in the layout of `Image`, for passing data without copying it.
/// `data` holds `height` rows of `stride()` bytes; FFI code (libwebp) relies on that.
#[derive(Clone, Copy, Debug)]
pub struct ImageView<'a> {
    pub width: u32,
    pub height: u32,
    pub channels: u8,
    pub data: &'a [u8],
}

impl ImageView<'_> {
    pub fn has_alpha(&self) -> bool {
        self.channels == 4
    }

    pub fn stride(&self) -> usize {
        self.width as usize * self.channels as usize
    }

    /// True when the view has alpha and every alpha value is 255.
    pub fn is_opaque(&self) -> bool {
        self.channels == 4 && is_opaque_rgba(self.data)
    }

    /// RGB copy of an RGBA view, without the alpha channel.
    pub fn to_rgb(&self) -> Image {
        Image::new(self.width, self.height, 3, rgba_to_rgb_vec(self.data))
    }
}

pub(crate) fn is_opaque_rgba(data: &[u8]) -> bool {
    let (blocks, rest) = data.as_chunks::<64>();
    for b in blocks {
        let mut acc = 0xffu8;
        for i in 0..16 {
            acc &= b[i * 4 + 3];
        }
        if acc != 255 {
            return false;
        }
    }
    rest.as_chunks::<4>().0.iter().all(|p| p[3] == 255)
}

pub(crate) fn rgba_to_rgb_vec(rgba: &[u8]) -> Vec<u8> {
    let pixels = rgba.len() / 4;
    let mut out = vec![0u8; pixels * 3];
    for (p, dst) in rgba.as_chunks::<4>().0.iter().zip(out.as_chunks_mut::<3>().0) {
        *dst = [p[0], p[1], p[2]];
    }
    out
}

pub(crate) fn rgb_to_rgba_vec(rgb: &[u8]) -> Vec<u8> {
    let pixels = rgb.len() / 3;
    let mut out = vec![0u8; pixels * 4];
    for (p, dst) in rgb.as_chunks::<3>().0.iter().zip(out.as_chunks_mut::<4>().0) {
        *dst = [p[0], p[1], p[2], 255];
    }
    out
}

/// Expand gray / gray+alpha samples to RGB / RGBA.
pub fn expand_gray(src: &[u8], has_alpha: bool) -> Vec<u8> {
    if has_alpha {
        let mut out = vec![0u8; (src.len() / 2) * 4];
        for (p, dst) in src.as_chunks::<2>().0.iter().zip(out.as_chunks_mut::<4>().0) {
            *dst = [p[0], p[0], p[0], p[1]];
        }
        out
    } else {
        let mut out = vec![0u8; src.len() * 3];
        for (&g, dst) in src.iter().zip(out.as_chunks_mut::<3>().0) {
            *dst = [g, g, g];
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_gray_drops_incomplete_alpha_pair() {
        assert_eq!(expand_gray(&[10, 200, 30], true), vec![10, 10, 10, 200]);
        assert_eq!(expand_gray(&[10, 20], false), vec![10, 10, 10, 20, 20, 20]);
    }
}
