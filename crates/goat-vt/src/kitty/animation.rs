//! Kitty graphics animation frames and pixel composition, ported from
//! Ghostty's graphics_animation.zig and graphics_pixel.zig.
//!
//! Frame 1 (the root frame) is the image's own data; frames 2..N live here.
//! Every frame is composed eagerly into a full image-sized RGBA buffer, so a
//! frame is always ready to display. An image is converted to RGBA the first
//! time an animation command composes into it.
//!
//! Playback is client-driven, like upstream herdr: `a=a,c=N` picks the
//! displayed frame. Gaps, the playback state and the loop count are stored
//! but nothing advances frames on a timer.

use super::command::{Composition, Format};

/// The gap of a new frame when the command gives none (Kitty's DEFAULT_GAP).
pub(crate) const DEFAULT_GAP_MS: u32 = 40;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum State {
    #[default]
    Stopped,
    /// Runs but parks on the last frame waiting for more (`s=2`).
    Loading,
    /// Runs and loops (`s=3`).
    Running,
}

#[derive(Clone, Debug)]
pub(crate) struct Frame {
    /// Image width * height * 4 bytes of RGBA.
    pub data: Vec<u8>,
    /// Zero means gapless: skipped during playback.
    pub gap_ms: u32,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Animation {
    /// `frames[i]` is protocol frame number `i + 2`.
    pub frames: Vec<Frame>,
    /// The root frame is created gapless; `a=a,r=1,z=N` gives it a gap.
    pub root_gap_ms: u32,
    /// Zero-based index of the displayed frame: 0 is the root frame.
    pub current_index: u32,
    pub state: State,
    /// Loops to play, 0 = infinite (`v` minus one).
    pub max_loops: u32,
}

impl Animation {
    /// Number of frames including the root frame.
    pub(crate) fn frame_count(&self) -> u32 {
        self.frames.len() as u32 + 1
    }

    pub(crate) fn set_gap_at(&mut self, index: u32, gap_ms: u32) {
        if index == 0 {
            self.root_gap_ms = gap_ms;
        } else if let Some(f) = self.frames.get_mut(index as usize - 1) {
            f.gap_ms = gap_ms;
        }
    }

    /// Frame bytes counted against the storage limit.
    pub(crate) fn frame_bytes(&self) -> usize {
        self.frames.iter().map(|f| f.data.len()).sum()
    }
}

/// Convert pixel data to RGBA. `data` length is a multiple of the format's
/// bytes per pixel (loading validated it). PNG data is already RGBA.
pub(crate) fn rgba_from_format(format: Format, data: &[u8]) -> Vec<u8> {
    match format {
        Format::Rgba | Format::Png => data.to_vec(),
        Format::Rgb => data
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        Format::Gray => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        Format::GrayAlpha => data
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
    }
}

/// Fill an RGBA buffer with a 0xRRGGBBAA color.
pub(crate) fn fill_background(data: &mut [u8], bg: u32) {
    let px = bg.to_be_bytes();
    for chunk in data.chunks_exact_mut(4) {
        chunk.copy_from_slice(&px);
    }
}

/// Compose a `src_width` x `src_height` RGBA rectangle onto a
/// `dst_width` x `dst_height` canvas at (x, y), clipping what falls outside.
#[allow(clippy::too_many_arguments)] // Mirrors Ghostty's composeRect signature.
pub(crate) fn compose_rect(
    dst: &mut [u8],
    dst_width: u32,
    dst_height: u32,
    src: &[u8],
    src_width: u32,
    src_height: u32,
    x: u32,
    y: u32,
    mode: Composition,
) {
    if x >= dst_width || y >= dst_height {
        return;
    }
    let width = src_width.min(dst_width - x) as usize;
    let height = src_height.min(dst_height - y) as usize;
    for row in 0..height {
        let dst_off = ((y as usize + row) * dst_width as usize + x as usize) * 4;
        let src_off = row * src_width as usize * 4;
        compose_row(
            &mut dst[dst_off..dst_off + width * 4],
            &src[src_off..src_off + width * 4],
            mode,
        );
    }
}

/// A rectangle of one full-size canvas, `width` x `height` at (x, y).
#[derive(Clone, Copy, Debug)]
pub(crate) struct CanvasRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl CanvasRect {
    fn row(&self, canvas_width: u32, row: usize) -> std::ops::Range<usize> {
        let start = ((self.y as usize + row) * canvas_width as usize + self.x as usize) * 4;
        start..start + self.width as usize * 4
    }
}

/// Copy the `src` rectangle out of a canvas (`a=c` composes from a copy so
/// source and destination may be the same frame).
pub(crate) fn copy_canvas_rect(canvas: &[u8], canvas_width: u32, src: CanvasRect) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.width as usize * src.height as usize * 4);
    for row in 0..src.height as usize {
        out.extend_from_slice(&canvas[src.row(canvas_width, row)]);
    }
    out
}

/// Compose tightly packed `src` rows onto the `dst` rectangle of a canvas.
/// The caller validated the rectangle against the canvas.
pub(crate) fn compose_canvas_rect(
    canvas: &mut [u8],
    canvas_width: u32,
    src: &[u8],
    dst: CanvasRect,
    mode: Composition,
) {
    let stride = dst.width as usize * 4;
    for row in 0..dst.height as usize {
        compose_row(
            &mut canvas[dst.row(canvas_width, row)],
            &src[row * stride..(row + 1) * stride],
            mode,
        );
    }
}

fn compose_row(dst: &mut [u8], src: &[u8], mode: Composition) {
    match mode {
        Composition::Overwrite => dst.copy_from_slice(src),
        Composition::AlphaBlend => {
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                src_over(d, s);
            }
        }
    }
}

/// Straight-alpha source-over in 16-bit integer space, exactly as wuffs
/// (`composite_nonpremul_nonpremul_u32_axxx`) computes it for Ghostty.
fn src_over(d: &mut [u8], s: &[u8]) {
    let wide = |v: u8| 0x101 * v as u32;
    let mut da = wide(d[3]);
    // A transparent destination takes the source exactly.
    if da == 0 {
        d.copy_from_slice(s);
        return;
    }
    let sa = wide(s[3]);
    let ia = 0xFFFF - sa;
    let mut c = [0u32; 3];
    for i in 0..3 {
        let premul = wide(d[i]) * da / 0xFFFF;
        c[i] = (wide(s[i]) * sa + premul * ia) / 0xFFFF;
    }
    da = sa + da * ia / 0xFFFF;
    for v in &mut c {
        if let Some(n) = (*v * 0xFFFF).checked_div(da) {
            *v = n;
        }
    }
    for i in 0..3 {
        d[i] = (c[i] >> 8) as u8;
    }
    d[3] = (da >> 8) as u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_conversion() {
        assert_eq!(
            rgba_from_format(Format::Rgb, &[1, 2, 3, 4, 5, 6]),
            [1, 2, 3, 255, 4, 5, 6, 255]
        );
        assert_eq!(
            rgba_from_format(Format::Gray, &[7, 8]),
            [7, 7, 7, 255, 8, 8, 8, 255]
        );
        assert_eq!(
            rgba_from_format(Format::GrayAlpha, &[7, 100, 8, 200]),
            [7, 7, 7, 100, 8, 8, 8, 200]
        );
        assert_eq!(rgba_from_format(Format::Rgba, &[1, 2, 3, 4]), [1, 2, 3, 4]);
    }

    #[test]
    fn fill_background_uses_rrggbbaa() {
        let mut buf = [9u8; 8];
        fill_background(&mut buf, 0x0102_0304);
        assert_eq!(buf, [1, 2, 3, 4, 1, 2, 3, 4]);
        fill_background(&mut buf, 0);
        assert_eq!(buf, [0; 8]);
    }

    #[test]
    fn compose_rect_clips() {
        // A 2x1 rectangle at (1, 1) on a 2x2 canvas: only its first pixel fits.
        let mut dst = [0u8; 16];
        compose_rect(
            &mut dst,
            2,
            2,
            &[1, 2, 3, 4, 5, 6, 7, 8],
            2,
            1,
            1,
            1,
            Composition::Overwrite,
        );
        let mut expect = [0u8; 16];
        expect[12..16].copy_from_slice(&[1, 2, 3, 4]);
        assert_eq!(dst, expect);

        let mut dst = [9u8; 16];
        compose_rect(&mut dst, 2, 2, &[1; 4], 1, 1, 2, 0, Composition::Overwrite);
        compose_rect(&mut dst, 2, 2, &[1; 4], 1, 1, 0, 2, Composition::Overwrite);
        assert_eq!(dst, [9; 16]);
    }

    #[test]
    fn alpha_blend_matches_wuffs() {
        // Same vectors as Ghostty's wuffs rgbaSrcOver test.
        let mut dst = [0, 0, 0, 255, 10, 20, 30, 40, 10, 20, 30, 40, 0, 0, 0, 0];
        let src = [
            255, 255, 255, 128, 100, 110, 120, 255, 100, 110, 120, 0, 200, 100, 50, 128,
        ];
        compose_row(&mut dst, &src, Composition::AlphaBlend);
        assert_eq!(
            dst,
            [128, 128, 128, 255, 100, 110, 120, 255, 10, 20, 30, 40, 200, 100, 50, 128]
        );
    }

    #[test]
    fn canvas_rect_copy_and_compose() {
        // 3x1 canvas: copy the pixel at x=0 onto x=2.
        let mut canvas = [1, 2, 3, 4, 0, 0, 0, 0, 9, 9, 9, 9];
        let rect = |x| CanvasRect {
            x,
            y: 0,
            width: 1,
            height: 1,
        };
        let src = copy_canvas_rect(&canvas, 3, rect(0));
        compose_canvas_rect(&mut canvas, 3, &src, rect(2), Composition::Overwrite);
        assert_eq!(canvas, [1, 2, 3, 4, 0, 0, 0, 0, 1, 2, 3, 4]);
    }
}
