//! Keep audio decoding/output independent of eframe repainting and occlusion.
//! An output that stopped, went missing or is no longer the system's is opened again.
use crate::audio::Audio;
use secpar_client::session::Sound;
use std::{sync::{Arc,Mutex,mpsc,atomic::{AtomicBool,Ordering}},time::{Duration,Instant}};
type Packet=(Instant,Sound);
type Sender=mpsc::SyncSender<Packet>;
pub type Sink=Arc<dyn Fn(Sound)+Send+Sync>;
#[derive(Clone,Default)]
pub struct Route(Arc<Mutex<Option<Sender>>>);
impl Route {
    pub fn sink(&self)->Sink {
        let route=self.clone();Arc::new(move|sound|{
            if let Some(sender)=route.0.lock().unwrap().as_ref(){let _=sender.try_send((Instant::now(),sound));}
        })
    }
    pub fn output(&self,worker:Option<&Worker>){*self.0.lock().unwrap()=worker.map(|w|w.sender.clone());}
}
/// Looking for an output again after one stopped or none was there.
const RETRY:Duration=Duration::from_secs(2);
/// A new output stays at least this long, so that [`Settled`] has caught up with it.
const STAY:Duration=Duration::from_secs(4);
/// An output that took nothing for this long is gone; macOS doesn't say so. Bluetooth takes a while
/// to begin.
const STALLED:Duration=Duration::from_secs(3);
const SLOW_START:Duration=Duration::from_secs(10);
#[derive(Default)]
struct State {details:String,problem:Option<String>}
pub struct Worker {sender:Sender,state:Arc<Mutex<State>>,live:Arc<AtomicBool>}
/// Whether an output still takes sound.
struct Beat {frames:u64,moved:Instant}
impl Beat {
    fn new(now:Instant)->Self {Self{frames:0,moved:now}}
    fn stalled(&mut self,frames:u64,now:Instant)->bool {
        if frames!=self.frames {(self.frames,self.moved)=(frames,now);}
        now.duration_since(self.moved)>if frames==0 {SLOW_START} else {STALLED}
    }
}
/// The system's default output, once it was the same twice: a headset that is plugged in comes and
/// goes for a moment.
#[derive(Default)]
struct Settled {before:Option<String>,now:Option<String>}
impl Settled {
    fn seen(&mut self,device:Option<String>) {
        if device.is_some() && device==self.before {self.now=device.clone();}
        self.before=device;
    }
}
/// Whether sound belongs on another device than the one open. Devices without a name stay.
fn other(open:Option<&str>,default:Option<&str>)->bool {matches!((open,default),(Some(open),Some(default)) if open!=default)}
/// Asked on a thread of its own: the system can take a moment to answer while devices come and go.
fn follow_default(live:&Arc<AtomicBool>)->Arc<Mutex<Settled>> {
    let settled=Arc::new(Mutex::new(Settled::default()));
    if !cfg!(target_os="linux") {
        let(to,live)=(Arc::downgrade(&settled),live.clone());
        let _=std::thread::Builder::new().name("secpar-sound-default".into()).spawn(move||while live.load(Ordering::Acquire) {
            let device=crate::audio::default_output();
            let Some(to)=to.upgrade() else {break};
            to.lock().unwrap().seen(device);drop(to);
            std::thread::sleep(Duration::from_secs(1));
        });
    }
    settled
}
impl Worker {
    /// Returns at once. The output opens on the worker's thread, and again whenever it stops or the
    /// system plays on another one; [`Worker::problem`] says why there is none.
    pub fn start()->Self {Self::with(Audio::new)}
    fn with(open:impl Fn()->Result<Audio,String>+Send+'static)->Self {
        let(sender,packets)=mpsc::sync_channel::<Packet>(16);
        let state=Arc::new(Mutex::new(State::default()));let status=state.clone();
        let live=Arc::new(AtomicBool::new(true));let running=live.clone();
        let spawned=std::thread::Builder::new().name("secpar-sound".into()).spawn(move||{
            let default=follow_default(&running);
            let mut player:Option<Audio>=None;
            let(mut beat,mut next)=(Beat::new(Instant::now()),Instant::now());
            let mut report=Instant::now();
            // Every 10 s: zero packets means the host sent no sound; packets without audible
            // frames means it reached this computer but not the speakers.
            let mut logged=Instant::now();
            while running.load(Ordering::Acquire) {
                let now=Instant::now();
                if let Some(old)=&player {
                    let stalled=!cfg!(target_os="linux") && beat.stalled(old.rendered(),now);
                    if old.failed() || stalled {
                        secpar_client::connlog::note("audio","client",&format!("output stopped {}",old.summary()),0);
                        player=None;next=next.min(now+RETRY);status.lock().unwrap().problem=Some("Audio output stopped".into());
                    }
                }
                let moved=player.as_ref().is_some_and(|p|other(p.device(),default.lock().unwrap().now.as_deref()));
                if (player.is_none() || moved) && now>=next {
                    // The old one plays until the new one is open.
                    let result=open();next=Instant::now()+RETRY;
                    match result {
                        Ok(new)=>{
                            secpar_client::connlog::note("audio","client",&format!("output open {}",new.output_name()),0);
                            beat=Beat::new(Instant::now());
                            *status.lock().unwrap()=State{details:new.details(),problem:None};
                            player=Some(new);next=Instant::now()+STAY;
                        }
                        Err(error)=>if player.is_none() {
                            let mut status=status.lock().unwrap();
                            if status.problem.as_ref()!=Some(&error) {secpar_client::connlog::note("audio","client",&format!("output failed: {error}"),0);}
                            *status=State{details:String::new(),problem:Some(error)};
                        }
                    }
                }
                let packet=packets.recv_timeout(Duration::from_millis(20));
                if let Err(mpsc::RecvTimeoutError::Disconnected)=packet {break;}
                // Without an output the sound is left out.
                let Some(player)=player.as_mut() else {continue};
                if let Ok((received,sound))=packet {
                    if running.load(Ordering::Acquire) && received.elapsed()<=Duration::from_millis(200) {player.packet(&sound);}
                }
                if logged.elapsed()>=Duration::from_secs(10){secpar_client::connlog::note("audio","client",&player.summary(),0);logged=Instant::now();}
                if report.elapsed()>=Duration::from_millis(200){status.lock().unwrap().details=player.details();report=Instant::now();}
            }
            // Output and decoder are destroyed on the thread that created them.
        });
        if spawned.is_err() {state.lock().unwrap().problem=Some("Audio output did not start".into());}
        Self{sender,state,live}
    }
    /// Why nothing plays, while that is so.
    pub fn problem(&self)->Option<String> {self.state.lock().unwrap().problem.clone()}
    pub fn details(&self)->String {self.state.lock().unwrap().details.clone()}
    pub fn packet(&self,sound:&Sound){let _=self.sender.try_send((Instant::now(),sound.clone()));}
}
impl Drop for Worker {fn drop(&mut self){self.live.store(false,Ordering::Release);}}

/// The real output, once it is open.
#[cfg(all(test,any(windows,target_os="linux")))]
fn opened()->Worker {
    let worker=Worker::start();let start=Instant::now();
    while worker.details().is_empty() {
        assert!(worker.problem().is_none() && start.elapsed()<Duration::from_secs(5),"output must open: {:?}",worker.problem());
        std::thread::sleep(Duration::from_millis(10));
    }
    worker
}
#[cfg(test)]
mod reopen_tests {
    use super::*;
    fn until(what:impl Fn()->bool) {
        let start=Instant::now();
        while !what() {assert!(start.elapsed()<Duration::from_secs(8));std::thread::sleep(Duration::from_millis(10));}
    }
    #[test]
    fn a_slow_device_does_not_hold_up_the_window() {
        let start=Instant::now();
        let worker=Worker::with(||{std::thread::sleep(Duration::from_millis(600));Ok(Audio::silent())});
        assert!(start.elapsed()<Duration::from_millis(300));
        assert_eq!((worker.problem(),worker.details()),(None,String::new()));
        until(||!worker.details().is_empty());
    }
    #[test]
    fn a_missing_device_is_waited_for() {
        let tries=AtomicBool::new(false);
        let worker=Worker::with(move||if tries.swap(true,Ordering::Relaxed) {Ok(Audio::silent())} else {Err("No audio output device".into())});
        until(||worker.problem().as_deref()==Some("No audio output device"));
        until(||worker.problem().is_none() && !worker.details().is_empty());
        worker.packet(&Sound{opus:vec![],after_pause:false,lost:0,twice:false});
        until(||worker.details().contains("Packets received: 1"));
    }
    #[test]
    fn a_stopped_device_is_opened_again() {
        let opened=Arc::new(std::sync::atomic::AtomicU32::new(0));let count=opened.clone();
        let worker=Worker::with(move||{let player=Audio::silent();if count.fetch_add(1,Ordering::Relaxed)==0 {player.fail();}Ok(player)});
        until(||opened.load(Ordering::Relaxed)==2);
        until(||worker.problem().is_none());
    }
    #[test]
    fn an_output_that_takes_nothing_is_gone() {
        let start=Instant::now();let at=|s:f32|start+Duration::from_secs_f32(s);
        let mut beat=Beat::new(start);
        assert!(!beat.stalled(0,at(9.)),"still starting");
        assert!(beat.stalled(0,at(10.5)));
        assert!(!beat.stalled(480,at(11.)));
        assert!(!beat.stalled(960,at(13.9)));
        assert!(!beat.stalled(960,at(16.8)));
        assert!(beat.stalled(960,at(17.)));
    }
    #[test]
    fn sound_follows_the_default_once_it_settled() {
        let mut settled=Settled::default();
        let mut seen=|device:Option<&str>|{settled.seen(device.map(str::to_owned));settled.now.clone()};
        assert_eq!(seen(Some("speakers")),None);
        assert_eq!(seen(Some("speakers")).as_deref(),Some("speakers"));
        assert_eq!(seen(Some("headset")).as_deref(),Some("speakers"));
        assert_eq!(seen(None).as_deref(),Some("speakers"));
        assert_eq!(seen(Some("headset")).as_deref(),Some("speakers"));
        assert_eq!(seen(Some("headset")).as_deref(),Some("headset"));
        assert!(other(Some("a"),Some("b")));
        assert!(!other(Some("a"),Some("a")) && !other(None,Some("a")) && !other(Some("a"),None));
    }
}
#[cfg(all(test,target_os="linux"))]
mod tests {
    use super::*;
    #[test]
    #[ignore="requires isolated desktop audio service; SECPAR_AUDIO_REVIEW=1"]
    fn audio_plays_and_recovers_without_any_ui_polling() {
        assert_eq!(std::env::var("SECPAR_AUDIO_REVIEW").as_deref(),Ok("1"));
        let worker=opened();
        let route=Route::default();route.output(Some(&worker));let sink=route.sink();
        let mut encoder=opus::Encoder::new(48000,opus::Channels::Stereo,opus::Application::Audio).unwrap();
        let start=Instant::now();let mut packet=vec![0u8;4096];
        for n in 0..240 {
            let samples:Vec<f32>=(0..480).flat_map(|i|{
                let phase=(n*480+i) as f32*440.*std::f32::consts::TAU/48000.;let s=phase.sin()*0.1;[s,s]
            }).collect();
            let bytes=encoder.encode_float(&samples,&mut packet).unwrap();sink(Sound{opus:packet[..bytes].to_vec(),after_pause:false,lost:0,twice:false});
            std::thread::sleep(Duration::from_millis(10));
            if n==100 {std::thread::sleep(Duration::from_millis(600));}
        }
        std::thread::sleep(Duration::from_millis(250));
        let details=worker.details();println!("{details}");
        assert!(details.contains("Packets received: 240"));assert!(details.contains("Decode errors: 0"));
        assert!(!worker.problem().is_some());assert!(start.elapsed()>Duration::from_secs(3));
        route.output(None);let stop=Instant::now();drop(worker);
        assert!(stop.elapsed()<Duration::from_millis(100),"Closing the UI must not wait for audio");
    }
}

#[cfg(all(test,windows))]
mod windows_tests {
    use super::*;
    #[test]
    #[ignore="opens the shared default output, with silence only; SECPAR_AUDIO_REVIEW=1"]
    fn default_output_opens_on_audio_thread_without_playing_content() {
        assert_eq!(std::env::var("SECPAR_AUDIO_REVIEW").as_deref(),Ok("1"));
        let worker=opened();
        std::thread::sleep(Duration::from_millis(80));
        assert!(!worker.problem().is_some());assert!(worker.details().contains("Packets received: 0"));
        let stop=Instant::now();drop(worker);assert!(stop.elapsed()<Duration::from_millis(100));
    }
}
