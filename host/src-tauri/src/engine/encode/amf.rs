//! Native AMD AMF. Bitrate changes apply to the running encoder (FFmpeg's AMF wrapper only read
//! the bitrate when it opened, so lowering it on a bad connection did nothing).
use super::{Codec, Encoded};
use std::{cell::Cell, ffi::c_void, ptr::NonNull};
use windows::{core::{Error, HRESULT, Interface}, Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D}};
unsafe extern "C" {
    fn secpar_amf_open(dev:*mut c_void,codec:u32,w:u32,h:u32,fps:u32,kbps:u32,quality:u32,status:*mut i32)->*mut c_void;
    fn secpar_amf_submit(enc:*mut c_void,tex:*mut c_void,stamp:u64,idr:bool,timings:*mut u64)->i32;
    fn secpar_amf_collect(enc:*mut c_void,data:*mut *const u8,size:*mut u32,out_stamp:*mut u64,key:*mut bool,timings:*mut u64)->i32;
    fn secpar_amf_bitrate(enc:*mut c_void,kbps:u32)->i32;
    fn secpar_amf_close(enc:*mut c_void);
}
fn checked(status:i32)->windows::core::Result<()> {
    if status==0 {Ok(())} else {Err(Error::new(HRESULT(0x80004005u32 as i32),format!("AMF status {status}")))}
}
pub(super) struct Encoder {raw:NonNull<c_void>,kbps:Cell<u32>,
    /// The last encode's stages in µs: -, submit, GPU wait, -, copy out, -.
    stages:[u64;6]}
impl Encoder {
    /// `quality`: 0 speed, 1 balanced, 2 quality, 3 high quality.
    pub fn new(dev:&ID3D11Device,codec:Codec,(w,h):(u32,u32),fps:u32,kbps:u32,quality:u32)->windows::core::Result<Self> {
        if w==0||h==0||fps==0||kbps==0 {return Err(Error::from_hresult(HRESULT(0x80070057u32 as i32)));}
        let mut status=0;
        // SAFETY: borrowed live COM device; the AMF context keeps its own reference.
        let raw=unsafe {secpar_amf_open(dev.as_raw(),codec as u32,w,h,fps,kbps,quality,&mut status)};
        checked(status)?;
        let raw=NonNull::new(raw).ok_or_else(||Error::new(HRESULT(0x80004005u32 as i32),"AMF is unavailable"))?;
        Ok(Self{raw,kbps:Cell::new(kbps),stages:[0;6]})
    }
    pub fn set_bitrate(&self,kbps:u32)->windows::core::Result<()> {
        // SAFETY: encode and configuration run serially on this session's video thread.
        checked(unsafe {secpar_amf_bitrate(self.raw.as_ptr(),kbps)})?;
        self.kbps.set(kbps);Ok(())
    }
    pub fn bitrate(&self)->u32 {self.kbps.get()}
    pub fn stages(&self)->[u64;6] {self.stages}
    /// Hands a frame to the GPU and returns; [`Encoder::collect`] waits for it.
    pub fn submit(&mut self,tex:&ID3D11Texture2D,capture_us:u64,idr:bool)->windows::core::Result<()> {
        self.stages=[0;6];
        // SAFETY: texture and bridge are live; the surface holds the texture until its output is out.
        checked(unsafe {secpar_amf_submit(self.raw.as_ptr(),tex.as_raw(),capture_us,idr,self.stages.as_mut_ptr())})
    }
    pub fn collect(&mut self)->windows::core::Result<Vec<Encoded>> {
        let (mut data,mut len,mut stamp,mut key)=(std::ptr::null(),0,0,false);
        // SAFETY: the bridge is live; returned bytes stay valid until the next collect/drop.
        checked(unsafe {secpar_amf_collect(self.raw.as_ptr(),&mut data,&mut len,&mut stamp,&mut key,self.stages.as_mut_ptr())})?;
        if data.is_null()||len==0 {return Err(Error::from_hresult(HRESULT(0x80004005u32 as i32)))}
        let data=unsafe {std::slice::from_raw_parts(data,len as usize)}.to_vec();
        Ok(vec![Encoded{data,key,capture_us:stamp,refresh:false,back:0,mark:0}])
    }
}
impl Drop for Encoder {fn drop(&mut self) {
    // SAFETY: unique ownership, closed once after the last encode returned.
    unsafe {secpar_amf_close(self.raw.as_ptr())};
}}
