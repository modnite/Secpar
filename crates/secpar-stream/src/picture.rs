//! A camera's raw pictures turned into the RGB picture that is sent. Here, and not in the app, because
//! this crate is always built for speed and this runs for every pixel 30 times a second.

/// How a raw picture's bytes are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Nv12,
    I420,
    Yuy2,
    Uyvy,
    /// Blue, green, red; rows padded to 4 bytes.
    Bgr24,
    /// Blue, green, red and one unused byte.
    Bgr32,
}

impl Layout {
    /// Bytes in one `w` x `h` picture.
    pub fn bytes(self, w: usize, h: usize) -> usize {
        match self {
            Layout::Nv12 | Layout::I420 => w * h + w.div_ceil(2) * 2 * h.div_ceil(2),
            Layout::Yuy2 | Layout::Uyvy => w.div_ceil(2) * 4 * h,
            Layout::Bgr24 => (w * 3).next_multiple_of(4) * h,
            Layout::Bgr32 => w * 4 * h,
        }
    }
}

/// BT.601 limited range, as webcams send it.
#[inline(always)]
fn yuv(y: u8, u: u8, v: u8) -> [u8; 3] {
    let (c, d, e) = (y as i32 - 16, u as i32 - 128, v as i32 - 128);
    let clamp = |x: i32| ((x + 128) >> 8).clamp(0, 255) as u8;
    [clamp(298 * c + 409 * e), clamp(298 * c - 100 * d - 208 * e), clamp(298 * c + 516 * d)]
}

/// One raw picture as RGB rows of `w * 3` bytes, the top one first. `bottom_up` is for BGR pictures
/// whose lowest row comes first. False when `raw` or `rgb` is too short.
pub fn to_rgb(layout: Layout, w: usize, h: usize, bottom_up: bool, raw: &[u8], rgb: &mut [u8]) -> bool {
    if w == 0 || h == 0 || raw.len() < layout.bytes(w, h) || rgb.len() < w * 3 * h {
        return false;
    }
    let (half, chroma) = (w.div_ceil(2), w * h);
    for (row, to) in rgb.chunks_exact_mut(w * 3).take(h).enumerate() {
        match layout {
            Layout::Yuy2 | Layout::Uyvy => {
                let line = &raw[row * half * 4..][..half * 4];
                for (to, p) in to.chunks_mut(6).zip(line.chunks_exact(4)) {
                    let (y0, u, y1, v) = if layout == Layout::Yuy2 { (p[0], p[1], p[2], p[3]) } else { (p[1], p[0], p[3], p[2]) };
                    to[..3].copy_from_slice(&yuv(y0, u, v));
                    if let Some(second) = to.get_mut(3..6) {
                        second.copy_from_slice(&yuv(y1, u, v));
                    }
                }
            }
            Layout::Nv12 => {
                let uv = &raw[chroma + (row / 2) * half * 2..][..half * 2];
                for ((to, y), uv) in to.chunks_mut(6).zip(raw[row * w..][..w].chunks(2)).zip(uv.chunks_exact(2)) {
                    for (to, y) in to.chunks_exact_mut(3).zip(y) {
                        to.copy_from_slice(&yuv(*y, uv[0], uv[1]));
                    }
                }
            }
            Layout::I420 => {
                let u = &raw[chroma + (row / 2) * half..][..half];
                let v = &raw[chroma + (h.div_ceil(2) + row / 2) * half..][..half];
                for (((to, y), u), v) in to.chunks_mut(6).zip(raw[row * w..][..w].chunks(2)).zip(u).zip(v) {
                    for (to, y) in to.chunks_exact_mut(3).zip(y) {
                        to.copy_from_slice(&yuv(*y, *u, *v));
                    }
                }
            }
            Layout::Bgr24 | Layout::Bgr32 => {
                let bytes = if layout == Layout::Bgr32 { 4 } else { 3 };
                let stride = layout.bytes(w, 1);
                let from = &raw[(if bottom_up { h - 1 - row } else { row }) * stride..][..w * bytes];
                for (to, p) in to.chunks_exact_mut(3).zip(from.chunks_exact(bytes)) {
                    to.copy_from_slice(&[p[2], p[1], p[0]]);
                }
            }
        }
    }
    true
}

/// Which source pixels make one pixel of a row (or column) of `to` pixels made from `from`, and how
/// much each counts: (first pixel, weights that add up to 1 << 14).
fn taps(from: usize, to: usize) -> Vec<(usize, Vec<u32>)> {
    let ratio = from as f32 / to as f32;
    let reach = ratio.max(1.);
    (0..to)
        .map(|i| {
            let centre = (i as f32 + 0.5) * ratio - 0.5;
            let first = (centre - reach).ceil().max(0.) as usize;
            let last = ((centre + reach).floor().max(0.) as usize).clamp(first, from - 1);
            let first = first.min(last);
            let near = |s: usize| (1. - (s as f32 - centre).abs() / reach).max(0.);
            let sum: f32 = (first..=last).map(near).sum();
            let mut weights: Vec<u32> = (first..=last).map(|s| if sum > 0. { (near(s) / sum * 16384.) as u32 } else { 0 }).collect();
            let missing = 16384 - weights.iter().sum::<u32>();
            let most = (0..weights.len()).max_by_key(|k| weights[*k]).unwrap_or(0);
            weights[most] += missing;
            (first, weights)
        })
        .collect()
}

/// The part (`x`, `y`, `w`, `h`) of an RGB picture whose rows are `stride` bytes apart, scaled to
/// `to_w` x `to_h`. Every source pixel counts when it gets smaller, so fine text does not flicker.
pub fn scale(data: &[u8], stride: usize, (x, y, w, h): (usize, usize, usize, usize), to_w: usize, to_h: usize) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || to_w == 0 || to_h == 0 || stride < (x + w) * 3 || data.len() < (y + h - 1) * stride + (x + w) * 3 {
        return None;
    }
    let line = |row: usize| &data[(y + row) * stride + x * 3..][..w * 3];
    let mut out = vec![0u8; to_w * to_h * 3];
    if (w, h) == (to_w, to_h) {
        for (row, to) in out.chunks_exact_mut(w * 3).enumerate() {
            to.copy_from_slice(line(row));
        }
        return Some(out);
    }
    let across = taps(w, to_w);
    // One row between the two passes, 6 bits finer than a byte.
    let mut sums = vec![0u32; w * 3];
    for (to, (first, weights)) in out.chunks_exact_mut(to_w * 3).zip(taps(h, to_h)) {
        sums.fill(128);
        for (k, weight) in weights.into_iter().enumerate() {
            for (sum, v) in sums.iter_mut().zip(line(first + k)) {
                *sum += *v as u32 * weight;
            }
        }
        for sum in &mut sums {
            *sum >>= 8;
        }
        for (px, (first, weights)) in to.chunks_exact_mut(3).zip(&across) {
            let (mut r, mut g, mut b) = (1 << 19, 1 << 19, 1 << 19);
            for (from, weight) in sums[first * 3..].chunks_exact(3).zip(weights) {
                r += from[0] * weight;
                g += from[1] * weight;
                b += from[2] * weight;
            }
            px.copy_from_slice(&[(r >> 20) as u8, (g >> 20) as u8, (b >> 20) as u8]);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{Layout::*, *};

    #[test]
    fn every_layout_gives_the_same_grey() {
        for (w, h) in [(4, 2), (5, 3), (1, 1)] {
            for layout in [Nv12, I420, Yuy2, Uyvy, Bgr24, Bgr32] {
                let mut raw = vec![128u8; layout.bytes(w, h)];
                match layout {
                    Nv12 | I420 => raw[..w * h].fill(126),
                    Yuy2 => raw.iter_mut().step_by(2).for_each(|v| *v = 126),
                    Uyvy => raw.iter_mut().skip(1).step_by(2).for_each(|v| *v = 126),
                    _ => {}
                }
                let mut out = vec![0u8; w * 3 * h];
                assert!(to_rgb(layout, w, h, false, &raw, &mut out));
                assert!(out.iter().all(|v| (125..=131).contains(v)), "{layout:?} {w}x{h} gave {out:?}");
                raw.pop();
                assert!(!to_rgb(layout, w, h, false, &raw, &mut out), "{layout:?} one byte short");
            }
        }
    }

    #[test]
    fn colours_and_rows_land_where_they_belong() {
        // Two rows of two pixels, blue then red.
        let raw = [255, 0, 0, 0, 255, 0, 0, 0, 0, 0, 255, 0, 0, 0, 255, 0];
        let mut out = [0u8; 12];
        to_rgb(Bgr32, 2, 2, true, &raw, &mut out);
        assert_eq!(out, [255, 0, 0, 255, 0, 0, 0, 0, 255, 0, 0, 255]);
        to_rgb(Bgr32, 2, 2, false, &raw, &mut out);
        assert_eq!(out, [0, 0, 255, 0, 0, 255, 255, 0, 0, 255, 0, 0]);
        // Two rows of red over two of blue.
        let (red, blue) = ((81u8, 90u8, 240u8), (41u8, 240u8, 110u8));
        let luma = [[red.0; 4], [blue.0; 4]].concat();
        let i420 = [&luma[..], &[red.1, blue.1, red.2, blue.2]].concat();
        let nv12 = [&luma[..], &[red.1, red.2, blue.1, blue.2]].concat();
        let packed = |uyvy: bool| [red, red, blue, blue].iter().flat_map(|c| if uyvy { [c.1, c.0, c.2, c.0] } else { [c.0, c.1, c.0, c.2] }).collect::<Vec<u8>>();
        for (layout, raw) in [(I420, i420), (Nv12, nv12), (Yuy2, packed(false)), (Uyvy, packed(true))] {
            let mut out = [0u8; 24];
            assert!(to_rgb(layout, 2, 4, false, &raw, &mut out));
            for px in out[..12].chunks(3) {
                assert!(px[0] > 240 && px[1] < 15 && px[2] < 15, "{layout:?} {out:?}");
            }
            for px in out[12..].chunks(3) {
                assert!(px[0] < 15 && px[1] < 15 && px[2] > 240, "{layout:?} {out:?}");
            }
        }
    }

    #[test]
    fn scaling_keeps_flat_colours_and_places() {
        for (w, h) in [(1920, 1080), (640, 360), (1024, 576), (3840, 2160), (1, 1)] {
            let flat: Vec<u8> = std::iter::repeat_n([255u8, 7, 128], w * h).flatten().collect();
            let out = scale(&flat, w * 3, (0, 0, w, h), 1280, 720).unwrap();
            assert_eq!(out.len(), 1280 * 720 * 3);
            assert!(out.chunks_exact(3).all(|p| p == [255, 7, 128]), "{w}x{h}");
        }
        // A brightness that grows to the right and down, cut out of a wider picture with padding.
        let (w, h, stride) = (1920, 1080, 1922 * 3);
        let mut data = vec![0u8; stride * h];
        for y in 0..h {
            for x in 0..w {
                data[y * stride + x * 3] = (x * 255 / w) as u8;
                data[y * stride + x * 3 + 1] = (y * 255 / h) as u8;
            }
        }
        let out = scale(&data, stride, (0, 0, w, h), 1280, 720).unwrap();
        for (x, y) in [(0, 0), (640, 360), (1279, 719), (100, 700)] {
            let px = &out[(y * 1280 + x) * 3..][..3];
            assert!((px[0] as i32 - (x * 255 / 1280) as i32).abs() <= 1 && (px[1] as i32 - (y * 255 / 720) as i32).abs() <= 1, "{x},{y} {px:?}");
        }
        assert_eq!(scale(&data, stride, (10, 0, 1920, 1080), 1280, 720), None, "outside the picture");
        assert_eq!(scale(&data[1..], stride, (3, 1, 1919, 1079), 1280, 720), None, "too short");
    }

    /// `cargo test --release picture -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn how_long_a_picture_takes() {
        let raw = vec![90u8; Bgr32.bytes(1920, 1080)];
        let mut rgb = vec![0u8; 1920 * 1080 * 3];
        for layout in [Bgr32, Nv12, Yuy2] {
            let t = std::time::Instant::now();
            (0..20).for_each(|_| assert!(to_rgb(layout, 1920, 1080, true, &raw, &mut rgb)));
            println!("{layout:?} {:?}", t.elapsed() / 20);
        }
        let t = std::time::Instant::now();
        (0..20).for_each(|_| assert!(scale(&rgb, 1920 * 3, (0, 0, 1920, 1080), 1280, 720).is_some()));
        println!("scale {:?}", t.elapsed() / 20);
    }
}
