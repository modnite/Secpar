//! Live thumbnails of the primary display, every 5 s while subscribed: a sharp WebP up to
//! 1280 px wide for clients that ask for it, else the 320 px JPEG older clients expect
//! (secpar-thumb). An unchanged screen is not sent again until secpar_thumb::RESEND passes.

use crate::agent::Outbox;
use secpar_thumb::{Format, Layout, Repeat, Shot, HD_WIDTH};
use std::time::Duration;

/// True if every sampled pixel is black (what DXGI returns before a frame has been presented).
fn is_black(bgra: &[u8]) -> bool {
    bgra.as_chunks::<4>().0.iter().step_by(97).all(|p| p[0] < 4 && p[1] < 4 && p[2] < 4)
}

/// Take previews without opening a GPU capture device, even on a black desktop.
fn grab() -> Option<(Vec<u8>, u32, u32, usize)> {
    crate::win::desk::follow();
    capture_gdi().filter(|(b, ..)| !is_black(b))
}

/// Primary display downscaled by GDI (halftone, i.e. area-averaged) straight into a
/// preview-sized system-memory DIB.
fn capture_gdi() -> Option<(Vec<u8>, u32, u32, usize)> {
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    // SAFETY: plain GDI calls on handles created and released here.
    unsafe {
        let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        if w <= 0 || h <= 0 {
            return None;
        }
        let (tw, th) = secpar_thumb::scaled_size(w as u32, h as u32, HD_WIDTH);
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

/// The screen as a preview, or None (e.g. on the lock screen).
fn shot() -> Option<Shot> {
    let (bgra, w, h, pitch) = grab()?;
    Shot::from_pixels(&bgra, w, h, pitch, Layout::Bgra, HD_WIDTH)
}

/// A ready-to-send thumbnail frame `[0x02][image]`, or None (e.g. on the lock screen).
pub fn frame(format: Format) -> Option<Vec<u8>> {
    shot()?.frame(format)
}

/// While subscribed: a thumbnail now, then every 5 s when the screen changed.
pub fn subscribe(out: Outbox, format: Format) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut repeat = Repeat::default();
        loop {
            if let Ok(Some(shot)) = tokio::task::spawn_blocking(shot).await {
                if repeat.due(&shot) {
                    if let Ok(Some(f)) = tokio::task::spawn_blocking(move || shot.frame(format)).await {
                        if !out.send_bin(f).await {
                            break;
                        }
                    }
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
    #[ignore = "requires an unlocked Windows desktop with visible content"]
    fn gdi_captures_the_thumbnail_without_dxgi() {
        let (pixels, w, h, pitch) = capture_gdi().expect("GDI thumbnail on an unlocked desktop");
        assert!(w <= HD_WIDTH);
        assert_eq!(pitch, w as usize * 4);
        assert_eq!(pixels.len(), pitch * h as usize);
        assert!(!is_black(&pixels), "GDI thumbnail is blank");
        eprintln!("GDI thumbnail: {w}x{h}, {} bytes of BGRA", pixels.len());
    }

    #[test]
    fn captures_this_pc_when_unlocked() {
        // The secure desktop (lock screen) can't be duplicated; then there is simply no frame.
        match (frame(Format::Jpeg), frame(Format::Webp)) {
            (Some(j), Some(w)) => {
                assert_eq!(&j[..3], &[2, 0xFF, 0xD8]);
                assert_eq!(&w[..5], &[2, b'R', b'I', b'F', b'F']);
            }
            _ => eprintln!("no frame (locked or no display)"),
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
