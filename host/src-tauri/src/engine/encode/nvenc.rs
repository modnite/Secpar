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
    fn secpar_nvenc_two_pass(enc:*mut c_void,on:bool)->i32;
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
    stages:[u64;6],
    fps:Cell<u32>,
    /// Decides about the first look; None: never.
    two_pass:Option<secpar_host_core::two_pass::TwoPass>}
/// Off until a test on a real card shows a better picture and no lost frames in games beside it
/// (`two_pass_on_this_card`). `SECPAR_NVENC_TWO_PASS=1` turns it on for one run.
const TWO_PASS:bool=false;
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
        Ok(Self {raw,kbps:Cell::new(kbps),refresh,sweep:false,codec,unmarked:false,sent:None,stages:[0;6],fps:Cell::new(fps),
            two_pass:(TWO_PASS||std::env::var_os("SECPAR_NVENC_TWO_PASS").is_some_and(|v|v=="1")).then(Default::default)})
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
        checked(unsafe {secpar_nvenc_fps(self.raw.as_ptr(),fps)})?;
        self.fps.set(fps);Ok(())
    }
    pub fn set_two_pass(&self,on:bool)->windows::core::Result<()> {
        // SAFETY: session is live, called by its owning encode thread between frames.
        checked(unsafe {secpar_nvenc_two_pass(self.raw.as_ptr(),on)})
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
        if let Some(on)=self.two_pass.as_mut().and_then(|t|t.frame(std::time::Instant::now(),timings.iter().sum(),self.fps.get())) {
            match self.set_two_pass(on) {
                Ok(())=>crate::log::line(&format!("stream: NVIDIA two-pass {}",if on {"on"} else {"off, encoding took too long"})),
                Err(e)=>{
                    crate::log::line(&format!("stream: NVIDIA two-pass refused ({})",e.message()));
                    if let Some(t)=self.two_pass.as_mut() {t.refused(std::time::Instant::now());}
                }
            }
        }
        Ok(vec![Encoded {data,key,capture_us,refresh:self.refresh,back:0,mark:0}])
    }
}
impl Drop for Encoder {fn drop(&mut self) {
    // SAFETY: unique ownership, destroyed once after the last encode completes.
    unsafe {secpar_nvenc_close(self.raw.as_ptr())};
}}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::convert::Convert;
    use std::sync::atomic::{AtomicBool,AtomicU64,Ordering::Relaxed};
    use std::sync::Arc;
    use std::time::{Duration,Instant};
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    fn texture(dev:&ID3D11Device,(w,h):(u32,u32),format:DXGI_FORMAT,bytes:&[u8],pitch:u32)->ID3D11Texture2D {
        let desc=D3D11_TEXTURE2D_DESC {Width:w,Height:h,MipLevels:1,ArraySize:1,Format:format,
            SampleDesc:DXGI_SAMPLE_DESC{Count:1,Quality:0},Usage:D3D11_USAGE_DEFAULT,
            BindFlags:D3D11_BIND_RENDER_TARGET.0 as u32|if format==DXGI_FORMAT_NV12 {0} else {D3D11_BIND_SHADER_RESOURCE.0 as u32},CPUAccessFlags:0,MiscFlags:0};
        let init=D3D11_SUBRESOURCE_DATA{pSysMem:bytes.as_ptr().cast(),SysMemPitch:pitch,SysMemSlicePitch:0};
        let mut t=None;
        // SAFETY: `bytes` holds the whole picture and outlives the call.
        unsafe {dev.CreateTexture2D(&desc,Some(&init),Some(&mut t)).unwrap()};
        t.unwrap()
    }

    /// One recording encoded with and without the first look: times on stdout, streams written beside
    /// the recording for a picture comparison, and what a game-like load beside it gets done.
    ///
    /// `SECPAR_TWO_PASS_CLIP`: raw 1920x1080 NV12 frames, at least 120. Needs an NVIDIA card nobody
    /// streams from: `cargo test --release two_pass_on_this_card -- --ignored --nocapture`.
    #[test]
    #[ignore="needs an NVIDIA card and a recording"]
    fn two_pass_on_this_card() {
        const SIZE:(u32,u32)=(1920,1080);
        let clip=std::path::PathBuf::from(std::env::var_os("SECPAR_TWO_PASS_CLIP").expect("SECPAR_TWO_PASS_CLIP"));
        let bytes=std::fs::read(&clip).unwrap();
        let _com=crate::engine::Com::init();
        let (dev,..)=crate::engine::capture::device("").expect("a graphics card");
        let frames:Vec<_>=bytes.chunks_exact((SIZE.0*SIZE.1*3/2) as usize).take(300).map(|f|texture(&dev,SIZE,DXGI_FORMAT_NV12,f,SIZE.0)).collect();
        drop(bytes);
        assert!(frames.len()>=120);
        // The load: full-screen shader passes as fast as the card allows, on a device of their own.
        let (stop,done)=(Arc::new(AtomicBool::new(false)),Arc::new(AtomicU64::new(0)));
        let load={
            let (stop,done)=(stop.clone(),done.clone());
            move ||std::thread::spawn(move || {
                let _com=crate::engine::Com::init();
                let (dev,ctx,..)=crate::engine::capture::device("").unwrap();
                let src=texture(&dev,(2560,1440),DXGI_FORMAT_B8G8R8A8_UNORM,&vec![90u8;2560*1440*4],2560*4);
                let mut conv=Convert::new(&dev,&ctx,(2560,1440),(2560,1440)).unwrap();
                let query={
                    let mut q=None;
                    // SAFETY: live device.
                    unsafe {dev.CreateQuery(&D3D11_QUERY_DESC{Query:D3D11_QUERY_EVENT,MiscFlags:0},Some(&mut q)).unwrap()};
                    q.unwrap()
                };
                while !stop.load(Relaxed) {
                    for _ in 0..8 {conv.convert(&src).unwrap();}
                    // SAFETY: live context; waits until the card did the passes, so they are counted when done.
                    unsafe {
                        ctx.End(&query);
                        while !stop.load(Relaxed) && ctx.GetData(&query,None,0,0).is_ok() && {let mut d=0i32;ctx.GetData(&query,Some((&mut d as *mut i32).cast()),4,0).is_ok() && d==0} {std::thread::yield_now();}
                    }
                    done.fetch_add(8,Relaxed);
                }
            })
        };
        let play=|codec:Codec,kbps:u32,fps:u32,two:bool,paced:bool,out:Option<&std::path::Path>|->(f64,u64,usize) {
            let mut enc=Encoder::with_quality(&dev,codec,SIZE,fps,kbps,1,true).unwrap();
            enc.two_pass=None;
            enc.set_two_pass(two).expect("the card takes the setting on a running encoder");
            let (mut data,mut times,began)=(Vec::new(),Vec::new(),Instant::now());
            for (i,f) in frames.iter().enumerate() {
                if paced {std::thread::sleep((began+Duration::from_secs_f64(i as f64/fps as f64)).saturating_duration_since(Instant::now()));}
                let t=Instant::now();
                enc.submit(f,i as u64*1_000_000/fps as u64,i==0).unwrap();
                for e in enc.collect().unwrap() {data.extend(e.data);}
                times.push(t.elapsed().as_micros() as u64);
            }
            if let Some(out)=out {std::fs::write(out,&data).unwrap();}
            times.sort_unstable();
            (times.iter().sum::<u64>() as f64/times.len() as f64/1000.,times[times.len()*99/100],data.len())
        };
        println!("two_pass codec kbps passes avg_ms p99_us bytes");
        for (codec,name) in [(Codec::H264,"h264"),(Codec::Hevc,"hevc")] {
            for kbps in [4_000,8_000,20_000] {
                for two in [false,true] {
                    let out=clip.with_file_name(format!("two_pass_{name}_{kbps}_{}.{name}",if two {2} else {1}));
                    let (avg,p99,len)=play(codec,kbps,60,two,false,Some(&out));
                    println!("two_pass {name} {kbps} {} {avg:.2} {p99} {len}",if two {2} else {1});
                }
            }
        }
        let worker=load();
        std::thread::sleep(Duration::from_secs(1));
        // Twice in turn, so a card that warms up doesn't favour one side.
        for round in 0..2 {
            for two in [false,true] {
                let (before,at)=(done.load(Relaxed),Instant::now());
                let (avg,p99,_)=play(Codec::H264,20_000,60,two,true,None);
                let rate=(done.load(Relaxed)-before) as f64/at.elapsed().as_secs_f64();
                println!("two_pass load round {round} passes {}: {rate:.0} shader passes/s, encode {avg:.2} ms avg, {p99} us p99",if two {2} else {1});
            }
        }
        stop.store(true,Relaxed);
        worker.join().unwrap();
    }
}
