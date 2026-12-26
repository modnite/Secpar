//! Native Intel Quick Sync through oneVPL. Refresh sweeps run on request, like NVENC's.
use super::{Codec, Encoded};
use std::{cell::Cell, ffi::c_void, ptr::NonNull};
use windows::{core::{Error, HRESULT, Interface}, Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D}};
unsafe extern "C" {
    fn secpar_qsv_open(dev:*mut c_void,codec:u32,w:u32,h:u32,fps:u32,kbps:u32,preset:u32,allow_refresh:bool,status:*mut i32)->*mut c_void;
    fn secpar_qsv_submit(enc:*mut c_void,tex:*mut c_void,stamp:u64,mode:u32,timings:*mut u64)->i32;
    fn secpar_qsv_collect(enc:*mut c_void,data:*mut *const u8,size:*mut u32,out_stamp:*mut u64,key:*mut bool,timings:*mut u64)->i32;
    fn secpar_qsv_bitrate(enc:*mut c_void,kbps:u32)->i32;
    fn secpar_qsv_renew(enc:*mut c_void,kbps:u32)->i32;
    fn secpar_qsv_keep(enc:*mut c_void,on:bool)->bool;
    fn secpar_qsv_kept(enc:*mut c_void)->u32;
    fn secpar_qsv_roomy(enc:*mut c_void,on:bool)->bool;
    fn secpar_qsv_mark(enc:*mut c_void)->u32;
    fn secpar_qsv_refresh(enc:*mut c_void)->bool;
    fn secpar_qsv_low_power(enc:*mut c_void)->bool;
    fn secpar_qsv_slots(enc:*mut c_void)->u32;
    fn secpar_qsv_close(enc:*mut c_void);
}
fn checked(status:i32)->windows::core::Result<()> {
    if status>=0 {Ok(())} else {Err(Error::new(HRESULT(0x80004005u32 as i32),format!("Quick Sync status {status}")))}
}
pub(super) struct Encoder {raw:NonNull<c_void>,kbps:Cell<u32>,
    /// A client lost a frame: the next one starts a refresh sweep.
    sweep:bool,
    /// The next frame is predicted from the kept picture alone.
    back:bool,
    /// The running sweep's mark; a runtime that leaves it out goes back to key frames for good.
    mark:secpar_host_core::care::SweepMark,unmarked:bool,key_next:bool,codec:Codec,fps:u32,
    /// The last encode's stages in µs: copy in, submit, GPU wait, -, copy out, -.
    stages:[u64;6]}
impl Encoder {
    /// `preset`: 1 (fastest) to 7 (best quality).
    pub fn new(dev:&ID3D11Device,codec:Codec,(w,h):(u32,u32),fps:u32,kbps:u32,preset:u32,allow_refresh:bool)->windows::core::Result<Self> {
        if w==0||h==0||fps==0||kbps==0 {return Err(Error::from_hresult(HRESULT(0x80070057u32 as i32)));}
        let mut status=0;
        // SAFETY: borrowed live COM device; the bridge keeps its own reference.
        let raw=unsafe {secpar_qsv_open(dev.as_raw(),codec as u32,w,h,fps,kbps,preset,allow_refresh,&mut status)};
        checked(status)?;
        let raw=NonNull::new(raw).ok_or_else(||Error::new(HRESULT(0x80004005u32 as i32),"Quick Sync is unavailable"))?;
        Ok(Self{raw,kbps:Cell::new(kbps),sweep:false,back:false,mark:Default::default(),unmarked:false,key_next:false,codec,fps,stages:[0;6]})
    }
    pub fn set_bitrate(&self,kbps:u32)->windows::core::Result<()> {
        // SAFETY: encode and configuration run serially on this session's video thread.
        checked(unsafe {secpar_qsv_bitrate(self.raw.as_ptr(),kbps)})?;
        self.kbps.set(kbps);Ok(())
    }
    /// The new bitrate with a key frame, after `set_bitrate` was refused.
    pub fn renew(&self,kbps:u32)->bool {
        // SAFETY: as in `set_bitrate`.
        let done=unsafe {secpar_qsv_renew(self.raw.as_ptr(),kbps)}>=0;
        if done {self.kbps.set(kbps)}
        done
    }
    pub fn bitrate(&self)->u32 {self.kbps.get()}
    pub fn stages(&self)->[u64;6] {self.stages}
    // SAFETY (these three): a live encoder owned by this wrapper.
    pub fn refreshing(&self)->bool {!self.unmarked&&unsafe {secpar_qsv_refresh(self.raw.as_ptr())}}
    /// False on GPUs without the fixed-function encoder (much slower).
    pub fn fast(&self)->bool {unsafe {secpar_qsv_low_power(self.raw.as_ptr())}}
    /// 2 when two frames are in flight (no low power), each with its own input surface.
    pub fn slots(&self)->u32 {unsafe {secpar_qsv_slots(self.raw.as_ptr())}}
    /// Heals a client's loss with one refresh sweep from the next frame. False without refresh.
    pub fn recover(&mut self)->bool {let on=self.refreshing(); self.sweep|=on; on}
    /// From the next `renew` on: keeps a picture a second to go back to after a loss, or stops. False when it can't.
    pub fn keep(&self,on:bool)->bool {unsafe {secpar_qsv_keep(self.raw.as_ptr(),on)}}
    /// Whether every viewer is close by. True when a `renew` would give a better picture for it.
    pub fn roomy(&self,on:bool)->bool {unsafe {secpar_qsv_roomy(self.raw.as_ptr(),on)}}
    /// The number of the picture [`Encoder::go_back`] would go back to; 0 without one.
    pub fn kept(&self)->u32 {unsafe {secpar_qsv_kept(self.raw.as_ptr())}}
    pub fn go_back(&mut self) {self.back=true}
    /// Hands a frame to the GPU and returns; [`Encoder::collect`] waits for what comes out.
    pub fn submit(&mut self,tex:&ID3D11Texture2D,capture_us:u64,idr:bool)->windows::core::Result<()> {
        self.stages=[0;6];
        let mode=if std::mem::take(&mut self.key_next)||idr {1} else if std::mem::take(&mut self.back) {3} else if std::mem::take(&mut self.sweep) {2} else {0};
        if mode==2 {self.mark.begin((self.fps/10).max(4))} else if mode==1 {(self.sweep,self.back)=(false,false)}
        // SAFETY: texture and bridge are live; the bridge copies the texture to its own surface.
        checked(unsafe {secpar_qsv_submit(self.raw.as_ptr(),tex.as_raw(),capture_us,mode,self.stages.as_mut_ptr())})
    }
    /// What came out: nothing while the frame is in flight, two when a reset brought out a kept one.
    pub fn collect(&mut self)->windows::core::Result<Vec<Encoded>> {
        let mut out=Vec::with_capacity(1);
        loop {
            let (mut data,mut len,mut stamp,mut key)=(std::ptr::null(),0,0,false);
            // SAFETY: the bridge is live; returned bytes stay valid until the next submit/collect/drop.
            let got=unsafe {secpar_qsv_collect(self.raw.as_ptr(),&mut data,&mut len,&mut stamp,&mut key,self.stages.as_mut_ptr())};
            checked(got)?;
            if got==0 {return Ok(out)}
            if data.is_null()||len==0 {return Err(Error::from_hresult(HRESULT(0x80004005u32 as i32)))}
            // SAFETY: as above, `len` bytes at `data`.
            let data=unsafe {std::slice::from_raw_parts(data,len as usize)}.to_vec();
            if self.mark.frame(key||secpar_stream::frame::recovery_frames(self.codec,&data).is_some()) {
                crate::log::line("stream: this Intel driver doesn't mark refresh sweeps; recovering with key frames instead");
                (self.unmarked,self.key_next)=(true,true);
            }
            out.push(Encoded{data,key,capture_us:stamp,refresh:self.refreshing(),back:0,mark:unsafe {secpar_qsv_mark(self.raw.as_ptr())}});
        }
    }
}
impl Drop for Encoder {fn drop(&mut self) {
    // SAFETY: unique ownership; frames in flight are finished by the runtime's close.
    unsafe {secpar_qsv_close(self.raw.as_ptr())};
}}
