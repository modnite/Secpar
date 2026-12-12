//! Pointer shapes from DXGI → RGBA PNG for `cursor.shape`, and CURSOR packet payloads.

use super::capture::Shape;

const MONOCHROME: u32 = 1;
const COLOR: u32 = 2;
const MASKED_COLOR: u32 = 4;

/// Straight RGBA pixels (w × h) of a DXGI pointer shape.
///
/// Pixels that invert the screen (a text cursor's I-beam) cannot be shown by a client's cursor or
/// a painted image, so they are drawn black with a 1 px white edge, which reads on any background.
pub fn rgba(s: &Shape) -> Option<(u32, u32, Vec<u8>)> {
    let (w, p) = (s.w as usize, s.pitch as usize);
    let (h, mut out, mut inverted) = match s.typ {
        COLOR | MASKED_COLOR => {
            let h = s.h as usize;
            let mut out = Vec::with_capacity(w * h * 4);
            let mut inverted = Vec::with_capacity(w * h);
            for y in 0..h {
                for px in s.data.get(y * p..y * p + w * 4)?.as_chunks::<4>().0 {
                    let (b, g, r, a) = (px[0], px[1], px[2], px[3]);
                    // MASKED_COLOR alpha 0: opaque colour; 0xFF: XOR with the screen (none where 0)
                    let invert = s.typ == MASKED_COLOR && a != 0 && (r | g | b) != 0;
                    inverted.push(invert);
                    out.extend(match s.typ {
                        MASKED_COLOR if a == 0 => [r, g, b, 255],
                        MASKED_COLOR => [0, 0, 0, 0],
                        _ => [r, g, b, a],
                    });
                }
            }
            (h, out, inverted)
        }
        MONOCHROME => {
            // AND mask on top, XOR mask below, 1 bit per pixel each
            let h = s.h as usize / 2;
            let bit = |row: usize, x: usize| s.data.get(row * p + x / 8).map(|b| b >> (7 - x % 8) & 1);
            let mut out = Vec::with_capacity(w * h * 4);
            let mut inverted = Vec::with_capacity(w * h);
            for y in 0..h {
                for x in 0..w {
                    let (and, xor) = (bit(y, x)?, bit(y + h, x)?);
                    inverted.push(and == 1 && xor == 1);
                    out.extend(match (and, xor) {
                        (0, 0) => [0, 0, 0, 255],
                        (0, _) => [255, 255, 255, 255],
                        _ => [0, 0, 0, 0],
                    });
                }
            }
            (h, out, inverted)
        }
        _ => return None,
    };
    outline_inverted(w, h, &mut out, &mut inverted);
    Some((s.w, h as u32, out))
}

/// Inverting pixels become black, and transparent pixels touching them white.
fn outline_inverted(w: usize, h: usize, out: &mut [u8], inverted: &mut [bool]) {
    if !inverted.contains(&true) {
        return;
    }
    for (i, &inv) in inverted.iter().enumerate() {
        if inv {
            out[i * 4..i * 4 + 4].copy_from_slice(&[0, 0, 0, 255]);
        }
    }
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if inverted[i] || out[i * 4 + 3] != 0 {
                continue;
            }
            let touches = (y.saturating_sub(1)..=(y + 1).min(h - 1))
                .any(|ny| (x.saturating_sub(1)..=(x + 1).min(w - 1)).any(|nx| inverted[ny * w + nx]));
            if touches {
                out[i * 4..i * 4 + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
    }
}

/// The shape as a PNG, at `scale` picture pixels per desktop pixel (the stream can be smaller than
/// the desktop), with its hot spot at that scale.
pub fn png(s: &Shape, scale: f32) -> Option<(Vec<u8>, i32, i32)> {
    let (w, h, px) = rgba(s)?;
    let mut image = image::RgbaImage::from_raw(w, h, px)?;
    let (mut hx, mut hy) = (s.hx, s.hy);
    if scale.is_finite() && (scale - 1.).abs() > 0.01 {
        let scale = scale.clamp(0.1, 4.);
        let (sw, sh) = (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1));
        let filter = if scale < 1. { image::imageops::FilterType::Triangle } else { image::imageops::FilterType::Nearest };
        image = image::imageops::resize(&image, sw, sh, filter);
        hx = (hx as f32 * sw as f32 / w as f32) as i32;
        hy = (hy as f32 * sh as f32 / h as f32) as i32;
    }
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(image.as_raw(), image.width(), image.height(), image::ExtendedColorType::Rgba8)
        .ok()?;
    Some((out, hx, hy))
}

/// The standard Windows cursor the pointer shows now, by its CSS name, so a client can show its own
/// system's matching cursor. None for an app's own cursor.
pub fn standard_name() -> Option<&'static str> {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let mut info = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
    // SAFETY: plain out-param call.
    unsafe { GetCursorInfo(&mut info) }.ok()?;
    if info.hCursor.is_invalid() {
        return None;
    }
    let names = [
        (IDC_ARROW, "default"),
        (IDC_IBEAM, "text"),
        (IDC_WAIT, "wait"),
        (IDC_APPSTARTING, "progress"),
        (IDC_CROSS, "crosshair"),
        (IDC_HAND, "pointer"),
        (IDC_HELP, "help"),
        (IDC_NO, "not-allowed"),
        (IDC_SIZEALL, "move"),
        (IDC_SIZENS, "ns-resize"),
        (IDC_SIZEWE, "ew-resize"),
        (IDC_SIZENWSE, "nwse-resize"),
        (IDC_SIZENESW, "nesw-resize"),
    ];
    // SAFETY: the system's shared cursors; nothing is freed.
    names.into_iter().find(|(id, _)| unsafe { LoadCursorW(None, *id) }.is_ok_and(|c| c == info.hCursor)).map(|(_, name)| name)
}

use image::ImageEncoder as _;

/// CURSOR plaintext: `x` i16 ‖ `y` i16 (stream pixels) ‖ `visible` u8.
pub fn packet(x: i32, y: i32, visible: bool) -> [u8; 5] {
    let mut b = [0u8; 5];
    b[..2].copy_from_slice(&(x.clamp(i16::MIN as i32, i16::MAX as i32) as i16).to_be_bytes());
    b[2..4].copy_from_slice(&(y.clamp(i16::MIN as i32, i16::MAX as i32) as i16).to_be_bytes());
    b[4] = visible as u8;
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monochrome_masks() {
        // 8x1 pointer: AND row then XOR row
        let s = Shape { typ: MONOCHROME, w: 8, h: 2, pitch: 1, hx: 0, hy: 0, data: vec![0b0000_1111, 0b0101_0101] };
        let (w, h, px) = rgba(&s).unwrap();
        assert_eq!((w, h), (8, 1));
        let a: Vec<[u8; 4]> = px.chunks(4).map(|c| c.try_into().unwrap()).collect();
        assert_eq!(a[0], [0, 0, 0, 255]); // AND 0, XOR 0 → black
        assert_eq!(a[1], [255, 255, 255, 255]); // AND 0, XOR 1 → white
        assert_eq!(a[5], [0, 0, 0, 255]); // AND 1, XOR 1 → inverted: black
        assert_eq!(a[4], [255, 255, 255, 255]); // AND 1, XOR 0 → transparent, but beside it: white edge
        assert_eq!(a[6], [255, 255, 255, 255]);
        assert_eq!(a[7], [0, 0, 0, 255]);
        // Nothing inverted: transparent stays transparent.
        let s = Shape { typ: MONOCHROME, w: 8, h: 2, pitch: 1, hx: 0, hy: 0, data: vec![0b0000_1111, 0b0100_0000] };
        assert_eq!(rgba(&s).unwrap().2[4 * 4..4 * 4 + 4], [0, 0, 0, 0]);
    }

    #[test]
    fn inverted_text_cursor_gets_a_white_edge() {
        // 3x3 masked colour: the middle pixel inverts, the rest is transparent (XOR with 0)
        let mut data = vec![0u8; 3 * 3 * 4];
        for px in data.chunks_mut(4) { px[3] = 0xFF; }
        data[4 * 4..4 * 4 + 4].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
        let s = Shape { typ: MASKED_COLOR, w: 3, h: 3, pitch: 12, hx: 1, hy: 1, data };
        let (_, _, px) = rgba(&s).unwrap();
        let a: Vec<[u8; 4]> = px.chunks(4).map(|c| c.try_into().unwrap()).collect();
        assert_eq!(a[4], [0, 0, 0, 255]);
        assert!(a.iter().enumerate().all(|(i, p)| i == 4 || *p == [255, 255, 255, 255]));
    }

    #[test]
    fn png_scales_with_the_picture() {
        let s = Shape { typ: COLOR, w: 32, h: 32, pitch: 128, hx: 10, hy: 20, data: vec![255; 32 * 32 * 4] };
        let (png, hx, hy) = png(&s, 0.5).unwrap();
        let image = image::load_from_memory(&png).unwrap();
        assert_eq!((image.width(), image.height(), hx, hy), (16, 16, 5, 10));
        assert_eq!(super::png(&s, 1.).unwrap().1, 10);
    }

    #[test]
    fn color_is_bgra_to_rgba_and_png() {
        let s = Shape { typ: COLOR, w: 1, h: 1, pitch: 4, hx: 0, hy: 0, data: vec![1, 2, 3, 200] };
        assert_eq!(rgba(&s).unwrap().2, vec![3, 2, 1, 200]);
        assert_eq!(&png(&s, 1.).unwrap().0[1..4], b"PNG");
    }

    #[test]
    fn cursor_packet_layout() {
        assert_eq!(packet(-2, 300, true), [0xFF, 0xFE, 0x01, 0x2C, 1]);
        assert_eq!(packet(70000, 0, false)[..2], [0x7F, 0xFF]);
    }
}
