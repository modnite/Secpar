//! Live thumbnails: the primary display, 320 px wide JPEG, every 5 s while subscribed.

use crate::agent::Outbox;
use std::time::Duration;
const WIDTH: u32 = 320;

pub fn scaled_size(w: u32, h: u32) -> (u32, u32) {
    let h = if w == 0 { 1 } else { ((h as f64 * WIDTH as f64 / w as f64).round() as u32).max(1) };
    (WIDTH, h)
}

/// Box-filters a BGRA image (row `pitch` bytes) down to `tw`×`th` RGB.
pub fn downscale(src: &[u8], w: u32, h: u32, pitch: usize, tw: u32, th: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((tw * th * 3) as usize);
    for ty in 0..th {
        let (y0, y1) = (ty * h / th, ((ty + 1) * h / th).max(ty * h / th + 1));
        for tx in 0..tw {
            let (x0, x1) = (tx * w / tw, ((tx + 1) * w / tw).max(tx * w / tw + 1));
            let mut sum = [0u32; 3];
            for y in y0..y1.min(h) {
                for x in x0..x1.min(w) {
                    let p = y as usize * pitch + x as usize * 4;
                    sum[0] += src[p + 2] as u32;
                    sum[1] += src[p + 1] as u32;
                    sum[2] += src[p] as u32;
                }
            }
            let n = ((y1.min(h) - y0) * (x1.min(w) - x0)).max(1);
            out.extend(sum.map(|s| (s / n) as u8));
        }
    }
    out
}

pub fn jpeg(rgb: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 60)
        .encode(rgb, w, h, image::ExtendedColorType::Rgb8)
        .ok()?;
    Some(buf)
}

/// True if every sampled pixel is black (what DXGI returns before a frame has been presented).
fn is_black(bgra: &[u8]) -> bool {
    bgra.as_chunks::<4>().0.iter().step_by(97).all(|p| p[0] < 4 && p[1] < 4 && p[2] < 4)
}

/// Take previews without opening a GPU capture device, even on a black desktop.
fn grab() -> Option<(Vec<u8>, u32, u32, usize)> {
    crate::win::desk::follow();
    capture_gdi().filter(|(b, ..)| !is_black(b))
}

/// Primary display downscaled by GDI directly into a thumbnail-sized system-memory DIB.
fn capture_gdi() -> Option<(Vec<u8>, u32, u32, usize)> {
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    // SAFETY: plain GDI calls on handles created and released here.
    unsafe {
        let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        if w <= 0 || h <= 0 {
            return None;
        }
        let (tw, th) = scaled_size(w as u32, h as u32);
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let mem = CreateCompatibleDC(Some(screen));
        let result = (|| {
            if mem.is_invalid() {
                return None;
            }
            let mut bi = BITMAPINFO::default();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = tw as i32;
            bi.bmiHeader.biHeight = -(th as i32);
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(mem), &bi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let old = SelectObject(mem, bmp.into());
            let result = if !old.is_invalid() && !bits.is_null() {
                let _ = SetStretchBltMode(mem, HALFTONE);
                let _ = SetBrushOrgEx(mem, 0, 0, None);
                if StretchBlt(mem, 0, 0, tw as i32, th as i32, Some(screen), 0, 0, w, h, SRCCOPY | CAPTUREBLT).as_bool() && GdiFlush().as_bool() {
                    let pitch = tw as usize * 4;
                    let bytes = std::slice::from_raw_parts(bits.cast::<u8>(), pitch * th as usize).to_vec();
                    Some((bytes, tw, th, pitch))
                } else {
                    None
                }
            } else {
                None
            };
            if !old.is_invalid() {
                SelectObject(mem, old);
            }
            let _ = DeleteObject(bmp.into());
            result
        })();
        if !mem.is_invalid() {
            let _ = DeleteDC(mem);
        }
        ReleaseDC(None, screen);
        result
    }
}

/// A ready-to-send thumbnail frame `[0x02][JPEG]`, or None (e.g. on the lock screen).
pub fn frame() -> Option<Vec<u8>> {
    let (bgra, w, h, pitch) = grab()?;
    let (tw, th) = scaled_size(w, h);
    let mut f = vec![2u8];
    f.extend(jpeg(&downscale(&bgra, w, h, pitch, tw, th), tw, th)?);
    Some(f)
}

/// While subscribed: a thumbnail now, then every 5 s.
pub fn subscribe(out: Outbox) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if let Ok(Some(f)) = tokio::task::spawn_blocking(frame).await {
                if !out.send_bin(f).await {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaling_keeps_aspect() {
        assert_eq!(scaled_size(2560, 1440), (320, 180));
        assert_eq!(scaled_size(1920, 1200), (320, 200));
        assert_eq!(scaled_size(1080, 1920), (320, 569));
        assert_eq!(scaled_size(200, 100), (320, 160));
        assert_eq!(scaled_size(0, 0), (320, 1));
    }

    #[test]
    fn downscale_averages_bgra_to_rgb() {
        // 4x2 BGRA, row pitch 20 (4 padding bytes): left half red, right half blue.
        let mut src = vec![0u8; 20 * 2];
        for y in 0..2 {
            for x in 0..4 {
                let p = y * 20 + x * 4;
                src[p..p + 4].copy_from_slice(if x < 2 { &[0, 0, 255, 255] } else { &[255, 0, 0, 255] });
            }
        }
        let rgb = downscale(&src, 4, 2, 20, 2, 1);
        assert_eq!(rgb, vec![255, 0, 0, 0, 0, 255]);
    }

    #[test]
    fn jpeg_has_markers() {
        let rgb = vec![128u8; 320 * 180 * 3];
        let j = jpeg(&rgb, 320, 180).unwrap();
        assert_eq!(&j[..2], &[0xFF, 0xD8]);
        assert_eq!(&j[j.len() - 2..], &[0xFF, 0xD9]);
    }

    #[test]
    #[ignore = "requires an unlocked Windows desktop with visible content"]
    fn gdi_captures_the_thumbnail_without_dxgi() {
        let (pixels, w, h, pitch) = capture_gdi().expect("GDI thumbnail on an unlocked desktop");
        assert_eq!(w, WIDTH);
        assert_eq!(pitch, WIDTH as usize * 4);
        assert_eq!(pixels.len(), pitch * h as usize);
        assert!(!is_black(&pixels), "GDI thumbnail is blank");
        eprintln!("GDI thumbnail: {w}x{h}, {} bytes of BGRA", pixels.len());
    }

    #[test]
    fn captures_this_pc_when_unlocked() {
        // The secure desktop (lock screen) can't be duplicated; then there is simply no frame.
        match frame() {
            Some(j) => assert_eq!(&j[..3], &[2, 0xFF, 0xD8]),
            None => eprintln!("no frame (locked or no display)"),
        }
    }

    #[test]
    fn capture_is_not_all_black_when_unlocked() {
        // DXGI hands back an all-black first frame unless we wait for a presented one
        if let Some((bgra, _, _, _)) = grab() {
            assert!(!is_black(&bgra), "captured an all-black frame");
        }
    }
}
