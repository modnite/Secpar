use image::{DynamicImage, Rgba, RgbaImage};

pub fn icon(brand: &DynamicImage, size: u32, hosting: bool) -> RgbaImage {
    let mut icon = brand.resize(size, size, image::imageops::FilterType::Lanczos3).to_rgba8();
    if hosting {
        let center = size as f32 * 0.78;
        let radius = size as f32 * 0.19;
        for (x, y, pixel) in icon.enumerate_pixels_mut() {
            let distance = (x as f32 + 0.5 - center).hypot(y as f32 + 0.5 - center);
            if distance <= radius {
                *pixel = if distance <= radius * 0.67 {
                    Rgba([114, 240, 173, 255])
                } else {
                    Rgba([23, 29, 39, 255])
                };
            }
        }
    }
    icon
}

pub fn tooltip(viewers: usize) -> String {
    match viewers {
        0 => "Secpar (no viewers connected)".into(),
        1 => "Secpar (1 viewer connected)".into(),
        n => format!("Secpar ({n} viewers connected)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incoming_viewers_change_the_tray_badge_and_tooltip() {
        let brand = image::load_from_memory(include_bytes!("../../assets/branding/secpar-icon.png")).unwrap();
        for size in [16, 22, 32, 44] {
            let idle = icon(&brand, size, false);
            let active = icon(&brand, size, true);
            let center = (size as f32 * 0.78) as u32;
            assert_eq!(active.dimensions(), (size, size));
            assert_eq!(active.get_pixel(0, 0), idle.get_pixel(0, 0));
            assert_eq!(active.get_pixel(center, center), &Rgba([114, 240, 173, 255]));
            assert_ne!(active, idle);
        }
        assert_eq!(tooltip(0), "Secpar (no viewers connected)");
        assert_eq!(tooltip(1), "Secpar (1 viewer connected)");
        assert_eq!(tooltip(3), "Secpar (3 viewers connected)");
    }
}
