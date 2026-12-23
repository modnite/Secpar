//! Runtime-loaded native NVENC. The bridge retains its input resource until output completes.
use super::{Codec, Encoded};
use std::{cell::Cell, ffi::c_void, ptr::NonNull};
use windows::{core::{Interface, Error, HRESULT}, Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D}};
unsafe extern "C" {
    fn secpar_nvenc_open(dev:*mut c_void,codec:u32,w:u32,h:u32,fps:u32,kbps:u32,quality:u32,allow_refresh:bool,error:*mut i32)->*mut c_void;
    fn secpar_nvenc_submit(enc:*mut c_void,tex:*mut c_void,time:u64,mode:u32,timings:*mut u64)->i32;
    fn secpar_nvenc_collect(enc:*mut c_void,data:*mut *const u8,size:*mut u32,key:*mut bool,timings:*mut u64)->i32;
    fn secpar_nvenc_fps(enc:*mut c_void,fps:u32)->i32;
    fn secpar_nvenc_bitrate(enc:*mut c_void,kbps:u32)->i32;
    fn secpar_nvenc_refresh(enc:*mut c_void)->bool;
    fn secpar_nvenc_sweep_frames(encoder:*mut c_void)->u32;
    fn secpar_nvenc_close(enc:*mut c_void);
}
fn checked(status:i32)->windows::core::Result<()> {
    if status==0 {Ok(())} else {Err(Error::new(HRESULT(0x80004005u32 as i32),format!("NVENC driver status {status}")))}
}
pub(super) struct Encoder {raw:NonNull<c_void>,kbps:Cell<u32>,refresh:bool,
    /// A client lost a frame: the next one starts a refresh sweep.
    sweep:bool,
    codec:Codec,
    /// A sweep came back without its recovery point mark, so clients can't tell when it is done:
    /// the next frame is a key frame, and losses get key frames from then on.
    unmarked:bool,
    /// The frame inside the encoder: when it was captured and how it was asked for.
    sent:Option<(u64,u32)>,
    /// The last encode's stages in µs: map, submit, GPU wait, lock, copy, unmap.
    stages:[u64;6]}
impl Encoder {
    pub fn new(dev:&ID3D11Device,codec:Codec,(w,h):(u32,u32),fps:u32,kbps:u32)->windows::core::Result<Self> {
        Self::with_quality(dev,codec,(w,h),fps,kbps,1,true)
    }
    pub fn with_quality(dev:&ID3D11Device,codec:Codec,(w,h):(u32,u32),fps:u32,kbps:u32,quality:u32,allow_refresh:bool)->windows::core::Result<Self> {
        if w==0||h==0||fps==0||kbps==0||kbps>u32::MAX/1000 {return Err(Error::from_hresult(HRESULT(0x80070057u32 as i32)));}
        let mut error=0;
        // SAFETY: borrowed live COM device; bridge retains its own reference.
        let ptr=unsafe {secpar_nvenc_open(dev.as_raw(),codec as u32,w,h,fps,kbps,quality,allow_refresh,&mut error)};
        checked(error)?;
        let raw=NonNull::new(ptr).ok_or_else(||Error::from_hresult(HRESULT(0x80004005u32 as i32)))?;
        // SAFETY: the session just opened.
        let refresh=unsafe {secpar_nvenc_refresh(raw.as_ptr())};
        Ok(Self {raw,kbps:Cell::new(kbps),refresh,sweep:false,codec,unmarked:false,sent:None,stages:[0;6]})
    }
    pub fn set_bitrate(&self,kbps:u32)->windows::core::Result<()> {
        if kbps==0||kbps>u32::MAX/1000 {return Err(Error::from_hresult(HRESULT(0x80070057u32 as i32)));}
        // SAFETY: session is live and called only by its owning encode thread.
        checked(unsafe {secpar_nvenc_bitrate(self.raw.as_ptr(),kbps)})?;
        self.kbps.set(kbps);Ok(())
    }
    /// A new frame rate for the running encoder, without a key frame.
    pub fn set_fps(&self,fps:u32)->windows::core::Result<()> {
        // SAFETY: session is live, called by its owning encode thread between frames.
        checked(unsafe {secpar_nvenc_fps(self.raw.as_ptr(),fps)})
    }
    pub fn bitrate(&self)->u32 {self.kbps.get()}
    pub fn stages(&self)->[u64;6] {self.stages}
    pub fn refreshing(&self)->bool {self.refresh}
    /// Heals a client's loss with one refresh sweep from the next frame. False without refresh.
    pub fn recover(&mut self)->bool {self.sweep|=self.refresh; self.refresh}
    /// Hands a frame to the GPU and returns; [`Encoder::collect`] waits for it.
    pub fn submit(&mut self,tex:&ID3D11Texture2D,capture_us:u64,idr:bool)->windows::core::Result<()> {
        // Always timed (six clock reads): a frame slower than its slot is logged by stage.
        self.stages=[0;6];
        let mode=if idr||std::mem::take(&mut self.unmarked) {1} else if std::mem::take(&mut self.sweep) {2} else {0};
        // SAFETY: texture and bridge are live; the bridge holds the texture until `collect`.
        checked(unsafe {secpar_nvenc_submit(self.raw.as_ptr(),tex.as_raw(),capture_us,mode,self.stages.as_mut_ptr())})?;
        self.sent=Some((capture_us,mode));Ok(())
    }
    pub fn collect(&mut self)->windows::core::Result<Vec<Encoded>> {
        let Some((capture_us,mode))=self.sent.take() else {return Ok(Vec::new())};
        let (mut data,mut len,mut key)=(std::ptr::null(),0,false);
        // SAFETY: the bridge is live; returned bytes remain valid until the next submit/drop.
        checked(unsafe {secpar_nvenc_collect(self.raw.as_ptr(),&mut data,&mut len,&mut key,self.stages.as_mut_ptr())})?;
        let timings=self.stages;
        if secpar_stream::timing::enabled() {
            use secpar_stream::timing::{self,Stage};
            let stages=[Stage::NvencMap,Stage::NvencSubmit,Stage::NvencWait,Stage::NvencLock,Stage::NvencCopy,Stage::NvencUnmap];
            for (stage,us) in stages.into_iter().zip(timings) {timing::duration(stage,std::time::Duration::from_micros(us));}
        }
        if data.is_null()||len==0 {return Err(Error::from_hresult(HRESULT(0x80004005u32 as i32)));}
        let mut data=unsafe {std::slice::from_raw_parts(data,len as usize)}.to_vec();
        if mode==2 && self.codec==Codec::Hevc {
            // SAFETY: the bridge is live.
            secpar_stream::frame::correct_hevc_sweep(&mut data,unsafe {secpar_nvenc_sweep_frames(self.raw.as_ptr())});
        }
        if mode==2 && secpar_stream::frame::recovery_frames(self.codec,&data).is_none() {
            crate::log::line(&format!("stream: this NVIDIA driver doesn't mark {:?} refresh sweeps; recovering with key frames instead",self.codec));
            (self.refresh,self.unmarked)=(false,true);
        }
        Ok(vec![Encoded {data,key,capture_us,refresh:self.refresh}])
    }
}
impl Drop for Encoder {fn drop(&mut self) {
    // SAFETY: unique ownership, destroyed once after the last encode completes.
    unsafe {secpar_nvenc_close(self.raw.as_ptr())};
}}
