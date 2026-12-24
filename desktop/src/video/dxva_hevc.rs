//! HEVC on the GPU without Media Foundation. Windows only has an HEVC decoder there once
//! Microsoft's extension is installed, but the graphics driver decodes HEVC either way: this
//! drives it through Direct3D 11, with hevc.rs reading what the driver has to be told.
use super::hevc::{self, Stream};
use super::DecodeError;
use windows::core::{Interface, BOOL};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};

/// The decoder for one stream size, with the surfaces it decodes into.
struct Session {
    decoder: ID3D11VideoDecoder,
    texture: ID3D11Texture2D,
    views: Vec<ID3D11VideoDecoderOutputView>,
    size: (u32, u32),
}

pub struct Direct {
    dev: ID3D11Device,
    video: ID3D11VideoDevice,
    ctx: ID3D11VideoContext,
    stream: Stream,
    session: Option<Session>,
}

/// A decoded surface: the texture, its place in it, and the part to show (x, y, width, height).
pub type Decoded = (ID3D11Texture2D, u32, (u32, u32, u32, u32));

fn desc(size: (u32, u32)) -> D3D11_VIDEO_DECODER_DESC {
    D3D11_VIDEO_DECODER_DESC { Guid: D3D11_DECODER_PROFILE_HEVC_VLD_MAIN, SampleWidth: size.0, SampleHeight: size.1, OutputFormat: DXGI_FORMAT_NV12 }
}

impl Direct {
    /// `None` when the driver doesn't decode HEVC Main.
    pub fn open(dev: &ID3D11Device, ctx: &ID3D11DeviceContext) -> Option<Direct> {
        let (video, ctx) = (dev.cast::<ID3D11VideoDevice>().ok()?, ctx.cast::<ID3D11VideoContext>().ok()?);
        // SAFETY: capability queries on a live device.
        let usable = unsafe {
            video.CheckVideoDecoderFormat(&D3D11_DECODER_PROFILE_HEVC_VLD_MAIN, DXGI_FORMAT_NV12).is_ok_and(|b: BOOL| b.as_bool())
        };
        let direct = Direct { dev: dev.clone(), video, ctx, stream: Stream::default(), session: None };
        (usable && direct.config((1920, 1088)).is_some()).then_some(direct)
    }

    /// The driver's setup that takes whole slices, unencrypted.
    fn config(&self, size: (u32, u32)) -> Option<D3D11_VIDEO_DECODER_CONFIG> {
        let desc = desc(size);
        // SAFETY: queries with valid descriptions and out-params.
        unsafe {
            let count = self.video.GetVideoDecoderConfigCount(&desc).ok()?;
            (0..count).find_map(|i| {
                let mut c = D3D11_VIDEO_DECODER_CONFIG::default();
                self.video.GetVideoDecoderConfig(&desc, i, &mut c).ok()?;
                (c.ConfigBitstreamRaw == 1).then_some(c)
            })
        }
    }

    fn session(&self, sps: &hevc::Sps) -> windows::core::Result<Session> {
        let config = self.config(sps.size).ok_or_else(windows::core::Error::empty)?;
        let count = Stream::surfaces(sps);
        // Drivers want HEVC surfaces in multiples of 128.
        let (width, height) = (sps.size.0.next_multiple_of(128), sps.size.1.next_multiple_of(128));
        // SAFETY: plain resource creation with valid descriptions and out-params.
        unsafe {
            let decoder = self.video.CreateVideoDecoder(&desc(sps.size), &config)?;
            let mut texture = None;
            self.dev.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: width,
                    Height: height,
                    MipLevels: 1,
                    ArraySize: count,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_DECODER.0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                },
                None,
                Some(&mut texture),
            )?;
            let texture = texture.ok_or_else(windows::core::Error::empty)?;
            let mut views = Vec::with_capacity(count as usize);
            for slice in 0..count {
                let mut view = None;
                let d = D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC {
                    DecodeProfile: D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
                    ViewDimension: D3D11_VDOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VDOV { ArraySlice: slice } },
                };
                self.video.CreateVideoDecoderOutputView(&texture, &d, Some(&mut view))?;
                views.push(view.ok_or_else(windows::core::Error::empty)?);
            }
            Ok(Session { decoder, texture, views, size: sps.size })
        }
    }

    pub fn flush(&mut self) {
        self.stream.flush();
    }

    /// Decodes one access unit. `Ok(None)` until a key frame has come.
    pub fn decode(&mut self, bytes: &[u8]) -> Result<Option<Decoded>, DecodeError> {
        let job = match self.stream.next(bytes) {
            Ok(Some(job)) => job,
            Ok(None) => return Ok(None),
            Err(hevc::Error::Invalid) => return Err(DecodeError::Invalid),
            Err(hevc::Error::Unsupported) => return Err(DecodeError::Device),
        };
        let sps = self.stream.active().ok_or(DecodeError::Invalid)?;
        let count = Stream::surfaces(sps) as usize;
        if self.session.as_ref().is_none_or(|s| s.size != sps.size || s.views.len() != count) {
            self.session = None;
            self.session = Some(self.session(sps).map_err(|_| DecodeError::Device)?);
        }
        let session = self.session.as_ref().ok_or(DecodeError::Device)?;
        let (data, control) = hevc::bitstream(&job.slices);
        self.submit(session, job.surface, &job.params, &data, &control).map_err(|_| DecodeError::Invalid)?;
        Ok(Some((session.texture.clone(), job.surface as u32, sps.visible)))
    }

    fn submit(&self, session: &Session, surface: u8, params: &[u8], data: &[u8], control: &[u8]) -> windows::core::Result<()> {
        // SAFETY: the decoder and view are live, and every begun frame is ended.
        unsafe {
            // The driver may still be busy with the frames before.
            let mut tries = 0;
            while let Err(e) = self.ctx.DecoderBeginFrame(&session.decoder, &session.views[surface as usize], 0, None) {
                tries += 1;
                if tries > 50 {
                    return Err(e);
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let buffers = [
                (D3D11_VIDEO_DECODER_BUFFER_PICTURE_PARAMETERS, params),
                (D3D11_VIDEO_DECODER_BUFFER_BITSTREAM, data),
                (D3D11_VIDEO_DECODER_BUFFER_SLICE_CONTROL, control),
            ];
            let filled = buffers.iter().try_for_each(|(kind, bytes)| self.fill(session, *kind, bytes));
            let sent = filled.and_then(|_| {
                let descs = buffers.map(|(kind, bytes)| D3D11_VIDEO_DECODER_BUFFER_DESC { BufferType: kind, DataSize: bytes.len() as u32, ..Default::default() });
                self.ctx.SubmitDecoderBuffers(&session.decoder, &descs)
            });
            let ended = self.ctx.DecoderEndFrame(&session.decoder);
            sent.and(ended)
        }
    }

    fn fill(&self, session: &Session, kind: D3D11_VIDEO_DECODER_BUFFER_TYPE, bytes: &[u8]) -> windows::core::Result<()> {
        // SAFETY: the driver's buffer is written only within the size it gave, then released.
        unsafe {
            let (mut size, mut p) = (0, std::ptr::null_mut());
            self.ctx.GetDecoderBuffer(&session.decoder, kind, &mut size, &mut p)?;
            let fits = !p.is_null() && size as usize >= bytes.len();
            if fits {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len());
            }
            self.ctx.ReleaseDecoderBuffer(&session.decoder, kind)?;
            if fits { Ok(()) } else { Err(windows::core::Error::empty()) }
        }
    }
}
