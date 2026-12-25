//! A client's camera as H.264 (docs/stream-protocol.md, Camera): the client's encoder, the host's
//! decoder, and the JPEG that Windows' virtual camera takes. The planes hold what a JPEG would hold:
//! BT.601, full range. Android encodes the same with MediaCodec.
use openh264::encoder::{BitRate, Complexity, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, RateControlMode, UsageType};
use openh264::formats::YUVSource;
use openh264::OpenH264API;

/// One 4:2:0 picture, rows without gaps. Both sides are even.
#[derive(Clone, Debug, PartialEq)]
pub struct Planes {
    pub w: usize,
    pub h: usize,
    /// Y, then U, then V.
    pub data: Vec<u8>,
}

impl Planes {
    pub fn y(&self) -> &[u8] {
        &self.data[..self.w * self.h]
    }
    pub fn u(&self) -> &[u8] {
        &self.data[self.w * self.h..self.w * self.h * 5 / 4]
    }
    pub fn v(&self) -> &[u8] {
        &self.data[self.w * self.h * 5 / 4..]
    }

    /// From packed RGB. None when the sizes do not fit.
    pub fn from_rgb(rgb: &[u8], w: usize, h: usize) -> Option<Planes> {
        if w == 0 || h == 0 || w % 2 != 0 || h % 2 != 0 || rgb.len() != w * h * 3 {
            return None;
        }
        let mut data = vec![0u8; w * h * 3 / 2];
        let (ys, uv) = data.split_at_mut(w * h);
        let (us, vs) = uv.split_at_mut(w * h / 4);
        for (y, p) in ys.iter_mut().zip(rgb.chunks_exact(3)) {
            *y = ((19_595 * p[0] as i32 + 38_470 * p[1] as i32 + 7_471 * p[2] as i32 + 32_768) >> 16) as u8;
        }
        let rows = rgb.chunks_exact(w * 6).zip(us.chunks_exact_mut(w / 2).zip(vs.chunks_exact_mut(w / 2)));
        for (two, (us, vs)) in rows {
            let (a, b) = two.split_at(w * 3);
            for (((a, b), u), v) in a.chunks_exact(6).zip(b.chunks_exact(6)).zip(us).zip(vs) {
                let sum = |c: usize| a[c] as i32 + a[c + 3] as i32 + b[c] as i32 + b[c + 3] as i32;
                let (r, g, bl) = (sum(0), sum(1), sum(2));
                let half = (128 << 18) + (1 << 17) - 1;
                *u = ((-11_059 * r - 21_709 * g + 32_768 * bl + half) >> 18) as u8;
                *v = ((32_768 * r - 27_439 * g - 5_329 * bl + half) >> 18) as u8;
            }
        }
        Some(Planes { w, h, data })
    }

    /// The same picture as JPEG.
    pub fn jpeg(&self, quality: u8) -> Option<Vec<u8>> {
        struct Rows<'a>(&'a Planes);
        impl jpeg_encoder::ImageBuffer for Rows<'_> {
            fn get_jpeg_color_type(&self) -> jpeg_encoder::JpegColorType {
                jpeg_encoder::JpegColorType::Ycbcr
            }
            fn width(&self) -> u16 {
                self.0.w as u16
            }
            fn height(&self) -> u16 {
                self.0.h as u16
            }
            fn fill_buffers(&self, row: u16, to: &mut [Vec<u8>; 4]) {
                let (w, row) = (self.0.w, row as usize);
                to[0].extend_from_slice(&self.0.y()[row * w..(row + 1) * w]);
                for (to, from) in to[1..3].iter_mut().zip([self.0.u(), self.0.v()]) {
                    let from = &from[row / 2 * (w / 2)..(row / 2 + 1) * (w / 2)];
                    to.extend(from.iter().flat_map(|c| [*c, *c]));
                }
            }
        }
        let mut out = Vec::with_capacity(self.w * self.h / 4);
        let mut encoder = jpeg_encoder::Encoder::new(&mut out, quality);
        encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::R_4_2_0);
        encoder.encode_image(Rows(self)).ok()?;
        Some(out)
    }
}

impl YUVSource for &Planes {
    fn dimensions(&self) -> (usize, usize) {
        (self.w, self.h)
    }
    fn strides(&self) -> (usize, usize, usize) {
        (self.w, self.w / 2, self.w / 2)
    }
    fn y(&self) -> &[u8] {
        Planes::y(self)
    }
    fn u(&self) -> &[u8] {
        Planes::u(self)
    }
    fn v(&self) -> &[u8] {
        Planes::v(self)
    }
}

/// Makes pictures that each need the one before, except full ones: the first, and after
/// [Encoder::full_picture].
pub struct Encoder {
    encoder: openh264::encoder::Encoder,
    size: (usize, usize),
    pub kbps: u32,
}

impl Encoder {
    pub fn new(w: usize, h: usize, fps: u32, kbps: u32) -> Result<Encoder, String> {
        let config = EncoderConfig::new()
            .usage_type(UsageType::CameraVideoRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .bitrate(BitRate::from_bps(kbps * 1000))
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            .complexity(Complexity::Low)
            .intra_frame_period(IntraFramePeriod::from_num_frames(0))
            .scene_change_detect(false)
            .skip_frames(true);
        let encoder = openh264::encoder::Encoder::with_api_config(OpenH264API::from_source(), config).map_err(|e| format!("H.264 encoder: {e}"))?;
        Ok(Encoder { encoder, size: (w, h), kbps })
    }

    pub fn full_picture(&mut self) {
        self.encoder.force_intra_frame();
    }

    /// None: left out to stay within the bitrate; the next one does not need it.
    pub fn encode(&mut self, picture: &Planes) -> Result<Option<Vec<u8>>, String> {
        if (picture.w, picture.h) != self.size {
            return Err("H.264 encoder: another picture size".into());
        }
        let stream = self.encoder.encode(&picture).map_err(|e| format!("H.264 encoder: {e}"))?;
        match stream.frame_type() {
            FrameType::Skip => Ok(None),
            FrameType::Invalid => Err("H.264 encoder: gave nothing".into()),
            _ => Ok(Some(stream.to_vec())),
        }
    }
}

/// A host's screen on the processor, for a computer whose graphics chip can't encode.
pub struct ScreenEncoder {
    encoder: openh264::encoder::Encoder,
    picture: Planes,
}

impl ScreenEncoder {
    pub fn new(w: usize, h: usize, fps: u32, kbps: u32) -> Result<ScreenEncoder, String> {
        if w == 0 || h == 0 || w % 2 != 0 || h % 2 != 0 {
            return Err(format!("H.264 encoder: {w}x{h}"));
        }
        let config = EncoderConfig::new()
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .bitrate(BitRate::from_bps(kbps * 1000))
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            .complexity(Complexity::Low)
            .intra_frame_period(IntraFramePeriod::from_num_frames(0))
            .scene_change_detect(false)
            .skip_frames(true);
        let encoder = openh264::encoder::Encoder::with_api_config(OpenH264API::from_source(), config).map_err(|e| format!("H.264 encoder: {e}"))?;
        Ok(ScreenEncoder { encoder, picture: Planes { w, h, data: vec![0; w * h * 3 / 2] } })
    }

    /// An NV12 picture whose rows are `stride` apart, the colour rows right after the `h` others.
    /// `key`: it must not need the ones before. Gives the data and whether it is such a one; None
    /// when it was left out to stay within the bitrate, which the next one does not need.
    pub fn encode(&mut self, nv12: &[u8], stride: usize, key: bool) -> Result<Option<(Vec<u8>, bool)>, String> {
        let Planes { w, h, data } = &mut self.picture;
        let (w, h) = (*w, *h);
        if stride < w || nv12.len() < stride * (h * 3 / 2 - 1) + w {
            return Err("H.264 encoder: another picture size".into());
        }
        let (ys, uv) = data.split_at_mut(w * h);
        let (us, vs) = uv.split_at_mut(w * h / 4);
        for (to, from) in ys.chunks_exact_mut(w).zip(nv12.chunks(stride)) {
            to.copy_from_slice(&from[..w]);
        }
        for ((us, vs), from) in us.chunks_exact_mut(w / 2).zip(vs.chunks_exact_mut(w / 2)).zip(nv12[stride * h..].chunks(stride)) {
            for ((u, v), two) in us.iter_mut().zip(vs).zip(from.chunks_exact(2)) {
                (*u, *v) = (two[0], two[1]);
            }
        }
        if key {
            self.encoder.force_intra_frame();
        }
        let stream = self.encoder.encode(&&self.picture).map_err(|e| format!("H.264 encoder: {e}"))?;
        match stream.frame_type() {
            FrameType::Skip => Ok(None),
            FrameType::Invalid => Err("H.264 encoder: gave nothing".into()),
            kind => Ok(Some((stream.to_vec(), matches!(kind, FrameType::IDR)))),
        }
    }
}

/// The host's side. After an error it needs a full picture.
pub struct Decoder(openh264::decoder::Decoder);

impl Decoder {
    pub fn new() -> Result<Decoder, String> {
        openh264::decoder::Decoder::new().map(Decoder).map_err(|e| format!("H.264 decoder: {e}"))
    }

    pub fn decode(&mut self, data: &[u8]) -> Result<Planes, String> {
        let picture = self.0.decode(data).map_err(|e| format!("H.264 decoder: {e}"))?.ok_or("H.264 decoder: gave nothing")?;
        let (w, h) = picture.dimensions();
        let (ys, us, vs) = picture.strides();
        if w % 2 != 0 || h % 2 != 0 || w > 1920 || h > 1088 {
            return Err(format!("H.264 decoder: {w}x{h}"));
        }
        let mut out = Vec::with_capacity(w * h * 3 / 2);
        for (plane, stride, w, h) in [(picture.y(), ys, w, h), (picture.u(), us, w / 2, h / 2), (picture.v(), vs, w / 2, h / 2)] {
            for row in plane.chunks(stride).take(h) {
                out.extend_from_slice(row.get(..w).ok_or("H.264 decoder: short row")?);
            }
        }
        Ok(Planes { w, h, data: out })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Something with edges, colours and movement.
    fn scene(w: usize, h: usize, n: usize) -> Vec<u8> {
        (0..w * h)
            .flat_map(|i| {
                let (x, y) = (i % w, i / w);
                let ball = (x as i32 - (w / 4 + n * 6) as i32).pow(2) + (y as i32 - h as i32 / 2).pow(2) < (h as i32 / 5).pow(2);
                if ball { [220, 60, 40] } else { [(x * 200 / w) as u8 + 20, (y * 200 / h) as u8 + 20, (((x / 32 + y / 32) % 2) * 60 + 60) as u8] }
            })
            .collect()
    }

    fn psnr(a: &[u8], b: &[u8]) -> f64 {
        assert_eq!(a.len(), b.len());
        let e = a.iter().zip(b).map(|(a, b)| (*a as f64 - *b as f64).powi(2)).sum::<f64>() / a.len() as f64;
        10. * (255. * 255. / e.max(1e-9)).log10()
    }

    #[test]
    fn colours_are_those_of_a_jpeg() {
        for (rgb, yuv) in [([255, 255, 255], [255, 128, 128]), ([0, 0, 0], [0, 128, 128]), ([255, 0, 0], [76, 85, 255]), ([0, 0, 255], [29, 255, 107]), ([0, 255, 0], [150, 44, 21])] {
            let p = Planes::from_rgb(&rgb.repeat(16), 4, 4).unwrap();
            for (got, want) in [p.y()[0], p.u()[0], p.v()[0]].into_iter().zip(yuv) {
                assert!((got as i32 - want as i32).abs() <= 1, "{rgb:?}: {got} for {want}");
            }
        }
        assert!(Planes::from_rgb(&[0; 27], 3, 3).is_none());
    }

    #[test]
    fn pictures_come_back_and_a_full_one_starts_over() {
        for (w, h, kbps) in [(1280, 720, 2200), (1920, 1080, 4400)] {
            let mut encoder = Encoder::new(w, h, 30, kbps).unwrap();
            let mut decoder = Decoder::new().unwrap();
            let (mut bytes, mut skipped) = (0, 0);
            for n in 0..30 {
                let picture = Planes::from_rgb(&scene(w, h, n), w, h).unwrap();
                let Some(data) = encoder.encode(&picture).unwrap() else { skipped += 1; continue };
                assert_eq!(&data[..4], &[0, 0, 0, 1]);
                assert_eq!(data[4] & 31 == 7, n == 0, "only the first is full");
                bytes += data.len();
                let back = decoder.decode(&data).unwrap();
                assert_eq!((back.w, back.h), (w, h));
                if n > 5 {
                    assert!(psnr(&picture.data, &back.data) > 32., "{}", psnr(&picture.data, &back.data));
                }
            }
            assert!(skipped < 6, "{skipped} left out");
            assert!(bytes * 8 < kbps as usize * 1500, "{bytes} bytes in a second");
            // A host that missed something goes on from the next full picture.
            let picture = Planes::from_rgb(&scene(w, h, 31), w, h).unwrap();
            encoder.full_picture();
            let full = encoder.encode(&picture).unwrap().unwrap();
            assert_eq!(full[4] & 31, 7);
            let back = Decoder::new().unwrap().decode(&full).unwrap();
            assert!(psnr(&picture.data, &back.data) > 28.);
            let jpeg = back.jpeg(80).unwrap();
            assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        }
    }

    #[test]
    fn a_screen_on_the_processor() {
        let (w, h, stride) = (1280, 720, 1344);
        let mut encoder = ScreenEncoder::new(w, h, 30, 4000).unwrap();
        let mut decoder = Decoder::new().unwrap();
        let (mut bytes, mut skipped) = (0, 0);
        for n in 0..60 {
            let p = Planes::from_rgb(&scene(w, h, n), w, h).unwrap();
            let mut nv12 = vec![0u8; stride * h * 3 / 2];
            for (to, from) in nv12.chunks_exact_mut(stride).zip(p.y().chunks_exact(w)) {
                to[..w].copy_from_slice(from);
            }
            for (y, to) in nv12[stride * h..].chunks_exact_mut(stride).enumerate() {
                for x in 0..w / 2 {
                    (to[x * 2], to[x * 2 + 1]) = (p.u()[y * w / 2 + x], p.v()[y * w / 2 + x]);
                }
            }
            nv12.truncate(stride * (h * 3 / 2 - 1) + w); // a driver may end the picture there
            let Some((data, key)) = encoder.encode(&nv12, stride, n == 20).unwrap() else { skipped += 1; continue };
            bytes += data.len();
            assert_eq!(key, n == 0 || n == 20, "{n}");
            assert_eq!(&data[..4], &[0, 0, 0, 1]);
            let back = decoder.decode(&data).unwrap();
            assert!(psnr(&p.data, &back.data) > 30., "{n}: {}", psnr(&p.data, &back.data));
            assert!(encoder.encode(&nv12[..stride * h], stride, false).is_err());
        }
        assert!(skipped < 12, "{skipped} left out");
        assert!(bytes * 8 < 2 * 4_000_000 * 3 / 2, "{bytes} bytes in two seconds");
        assert!(ScreenEncoder::new(1281, 720, 30, 4000).is_err());
    }

    #[test]
    fn nonsense_is_an_error_and_no_picture() {
        let mut decoder = Decoder::new().unwrap();
        assert!(decoder.decode(&[0, 0, 0, 1, 0x41, 1, 2, 3, 4, 5, 6, 7]).is_err());
        assert!(decoder.decode(&[0, 0, 0, 1]).is_err());
    }

    /// `cargo test --release how_long -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn how_long_each_part_takes() {
        for (w, h, kbps) in [(1280, 720, 2200), (1920, 1080, 4400)] {
            let scenes: Vec<_> = (0..30).map(|n| scene(w, h, n)).collect();
            let time = |what: &str, f: &mut dyn FnMut(usize)| {
                let start = std::time::Instant::now();
                (0..30).for_each(|n| f(n));
                println!("{w}x{h} {what}: {:.1} ms", start.elapsed().as_secs_f32() * 1000. / 30.);
            };
            let mut planes = vec![];
            time("to planes", &mut |n| planes.push(Planes::from_rgb(&scenes[n], w, h).unwrap()));
            let (mut encoder, mut data) = (Encoder::new(w, h, 30, kbps).unwrap(), vec![]);
            time("encode", &mut |n| data.extend(encoder.encode(&planes[n]).unwrap()));
            let (mut decoder, mut back) = (Decoder::new().unwrap(), vec![]);
            let mut screen = ScreenEncoder::new(w, h, 30, kbps).unwrap();
            let nv12: Vec<Vec<u8>> = planes.iter().map(|p| p.y().iter().copied().chain(p.u().iter().zip(p.v()).flat_map(|(u, v)| [*u, *v])).collect()).collect();
            time("encode a screen", &mut |n| assert!(screen.encode(&nv12[n], w, false).is_ok()));
            time("decode", &mut |n| if let Some(d) = data.get(n) { back.push(decoder.decode(d).unwrap()) });
            time("to JPEG", &mut |n| assert!(back[n % back.len()].jpeg(80).is_some()));
        }
    }
}
