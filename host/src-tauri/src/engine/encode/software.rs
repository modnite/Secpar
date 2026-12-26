//! H.264 on the processor: the last resort, so a computer whose graphics driver is broken can still
//! be reached and repaired.
use secpar_host_core::ScreenEncoder;
use windows::Win32::Graphics::Direct3D11::*;

/// The most it is asked for.
pub const SIZE: (u32, u32) = (1280, 720);
pub const FPS: u32 = 30;

pub struct Encoder {
    encoder: ScreenEncoder,
    ctx: ID3D11DeviceContext,
    copy: ID3D11Texture2D,
    kbps: u32,
}

fn failed(message: String) -> windows::core::Error {
    windows::core::Error::new(windows::Win32::Foundation::E_FAIL, message)
}

impl Encoder {
    pub fn new(dev: &ID3D11Device, (w, h): (u32, u32), fps: u32, kbps: u32) -> windows::core::Result<Encoder> {
        let encoder = ScreenEncoder::new(w as usize, h as usize, fps, kbps).map_err(failed)?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w, Height: h, MipLevels: 1, ArraySize: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0,
        };
        let mut copy = None;
        // SAFETY: a valid description and out-param on a live device.
        let ctx = unsafe {
            dev.CreateTexture2D(&desc, None, Some(&mut copy))?;
            dev.GetImmediateContext()?
        };
        Ok(Encoder { encoder, ctx, copy: copy.ok_or_else(|| failed("no texture to read".into()))?, kbps })
    }

    pub fn bitrate(&self) -> u32 {
        self.kbps
    }

    pub fn encode(&mut self, tex: &ID3D11Texture2D, capture_us: u64, key: bool) -> windows::core::Result<Vec<super::Encoded>> {
        let (w, h) = {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            // SAFETY: out-param of a live texture.
            unsafe { self.copy.GetDesc(&mut d) };
            (d.Width as usize, d.Height as usize)
        };
        // SAFETY: both textures belong to this device and have the same size and format. Mapping
        // waits for the copy, and the mapped rows (picture, then colour) are read before Unmap.
        let made = unsafe {
            self.ctx.CopyResource(&self.copy, tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&self.copy, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let stride = m.RowPitch as usize;
            let nv12 = std::slice::from_raw_parts(m.pData as *const u8, stride * (h * 3 / 2 - 1) + w);
            let made = self.encoder.encode(nv12, stride, key);
            self.ctx.Unmap(&self.copy, 0);
            made
        };
        Ok(made.map_err(failed)?.map(|(data, key)| super::Encoded { data, key, capture_us, refresh: false, back: 0, mark: 0 }).into_iter().collect())
    }
}
