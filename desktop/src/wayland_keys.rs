//! Native keyboard events and compositor shortcut inhibition for our own Wayland surface.
//! No global keyboard grab. Inhibition exists only while a focused stream accepts keys.
use crate::keys::{EscapeKeys, Filter};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};
use wayland_client::{backend::{Backend,ObjectId}, protocol::{wl_registry,wl_seat,wl_keyboard,wl_surface},
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1 as manager,
    zwp_keyboard_shortcuts_inhibitor_v1 as inhibitor,
};

pub use crate::keys::Output;
/// The stream's hold on system keys on Linux: the shortcut inhibitor on Wayland, a keyboard grab on X11.
pub enum SystemKeys { Wayland(Keyboard), X11(crate::x11_keys::Keyboard) }
impl SystemKeys {
    pub fn new(cc:&eframe::CreationContext<'_>)->Option<Self> {
        Keyboard::new(cc).map(Self::Wayland).or_else(||crate::x11_keys::Keyboard::new(cc).map(Self::X11))
    }
    /// Asks `ctx` for a frame when keys arrive that the window itself hears nothing of.
    pub fn update(&mut self,wanted:bool,escape:EscapeKeys,ctx:&eframe::egui::Context)->(bool,Vec<Output>) {
        match self {
            Self::Wayland(k)=>{
                let out=k.update(wanted,escape);
                if let Some(wait)=k.next(wanted,out.0) {crate::present::draw_in(ctx,wait);}
                out
            }
            Self::X11(k)=>k.update(wanted,escape,ctx),
        }
    }
}
#[derive(Default)]
struct State {
    surface:u32,
    manager:Option<manager::ZwpKeyboardShortcutsInhibitManagerV1>,
    seat:Option<wl_seat::WlSeat>,
    keyboard:Option<wl_keyboard::WlKeyboard>,
    focused:bool, active:bool, wanted:bool,
    inhibitor_id:Option<ObjectId>,
    down:BTreeSet<u16>, filter:Option<Filter>, escape:EscapeKeys,
    out:Vec<Output>,
    repeat:Repeat,
    /// The compositor's keymap, and which of its layouts is in use.
    keymap:String, group:u32,
}
/// Wayland never sends repeat events: each client repeats held keys itself, at the rate the
/// compositor gives in repeat_info. Without this a held arrow or Backspace reached a Windows host
/// (which does not repeat injected keys) exactly once.
struct Repeat { rate:u32, delay:Duration, key:Option<(u16,Instant)> }
impl Default for Repeat {
    // Used until the compositor sends repeat_info: the usual 25 per second after 600 ms.
    fn default()->Self {Self{rate:25,delay:Duration::from_millis(600),key:None}}
}
impl Repeat {
    fn interval(&self)->Duration {Duration::from_micros(1_000_000/u64::from(self.rate.max(1)))}
    /// The repeats due by `now`, at most a few per frame so a stalled frame cannot flood the host.
    fn due(&mut self,now:Instant)->Option<(u16,u32)> {
        let (vk,mut next)=self.key?;
        let mut count=0;
        while now>=next && count<4 {count+=1;next+=self.interval();}
        if now>=next {next=now+self.interval();}
        self.key=Some((vk,next));
        (count>0).then_some((vk,count))
    }
}
/// Keys that xkb never repeats.
fn repeats(vk:u16)->bool {!matches!(vk,0x10..=0x12|0x14|0x5B|0x5C|0x90|0x91|0xA0..=0xA5)}
impl State {
    fn learn_layout(&self) {crate::layout::learn(|pos|crate::layout::in_keymap(&self.keymap,self.group as usize,pos));}
    fn release(&mut self) {
        self.repeat.key=None;
        if let Some(filter)=&mut self.filter {self.out.extend(filter.release_all().into_iter().map(|(vk,down)|Output::Key(vk,down)));}
        self.filter=None;
    }
}
pub struct Keyboard {
    connection:Connection, queue:EventQueue<State>, state:State,
    surface:wl_surface::WlSurface,
    inhibitor:Option<inhibitor::ZwpKeyboardShortcutsInhibitorV1>,
}
impl Keyboard {
    pub fn new(cc:&eframe::CreationContext<'_>)->Option<Self> {
        let RawDisplayHandle::Wayland(display)=cc.display_handle().ok()?.as_raw() else {return None};
        let RawWindowHandle::Wayland(window)=cc.window_handle().ok()?.as_raw() else {return None};
        // SAFETY: eframe owns these live objects and outlives App and this helper.
        // The foreign backend does not disconnect the borrowed display on drop.
        let backend=unsafe {Backend::from_foreign_display(display.display.as_ptr().cast())};
        let connection=Connection::from_backend(backend);
        let id=unsafe {ObjectId::from_ptr(wl_surface::WlSurface::interface(),window.surface.as_ptr().cast()).ok()?};
        let surface=wl_surface::WlSurface::from_id(&connection,id).ok()?;
        let queue=connection.new_event_queue();
        let state=State{surface:surface.id().protocol_id(),..Default::default()};
        connection.display().get_registry(&queue.handle(),());
        // winit owns reads on this borrowed display. A roundtrip here can consume
        // its startup configure events before its event loop has begun dispatching.
        connection.flush().ok()?;
        Some(Self {connection,queue,state,surface,inhibitor:None})
    }
    /// When to look again. A key press needs no timer: the compositor sends it to winit's keyboard
    /// too, and that draws a frame. Only a held key's next repeat and the compositor's answer to a
    /// new inhibitor come without one.
    fn next(&self,wanted:bool,active:bool)->Option<Duration> {
        if !wanted {return None;}
        if !active {return (self.inhibitor.is_some() && self.state.focused).then_some(Duration::from_millis(20));}
        self.state.repeat.key.map(|(_,at)|at.saturating_duration_since(Instant::now()))
    }
    pub fn update(&mut self,wanted:bool,escape:EscapeKeys)->(bool,Vec<Output>) {
        // winit reads the shared display. Dispatch only objects on our own event queue.
        if self.queue.dispatch_pending(&mut self.state).is_err() {self.state.active=false;self.state.release();}
        if self.state.escape!=escape {self.state.release();self.state.escape=escape;}
        if wanted && self.state.active && self.state.focused {
            if let (Some((vk,count)),Some(filter))=(self.state.repeat.due(Instant::now()),&mut self.state.filter) {
                for _ in 0..count {
                    let verdict=filter.key(vk,true);
                    if verdict.send.is_empty() {self.state.repeat.key=None;break;}
                    self.state.out.extend(verdict.send.into_iter().map(|(vk,down)|Output::Key(vk,down)));
                }
            }
        }
        #[cfg(feature="ui-review")]
        if self.state.wanted!=wanted && std::env::var_os("SECPAR_REVIEW_KEYS").is_some() {
            eprintln!("review_wayland wanted={wanted} seat={} manager={} focused={}",self.state.seat.is_some(),self.state.manager.is_some(),self.state.focused);
        }
        self.state.wanted=wanted;
        if wanted && self.inhibitor.is_none() {
            if let (Some(manager),Some(seat))=(&self.state.manager,&self.state.seat) {
                let inhibitor=manager.inhibit_shortcuts(&self.surface,seat,&self.queue.handle(),());
                self.state.inhibitor_id=Some(inhibitor.id());
                self.inhibitor=Some(inhibitor);
            }
        } else if !wanted {
            self.state.release();self.state.active=false;self.state.inhibitor_id=None;
            if let Some(inhibitor)=self.inhibitor.take() {if inhibitor.is_alive(){inhibitor.destroy();}}
        }
        let _=self.connection.flush();
        let active=wanted && self.state.active && self.state.focused;
        (active,std::mem::take(&mut self.state.out))
    }
}
impl Drop for Keyboard {
    fn drop(&mut self) {
        if let Some(inhibitor)=self.inhibitor.take(){if inhibitor.is_alive(){inhibitor.destroy();}}
        if let Some(keyboard)=self.state.keyboard.take(){if keyboard.is_alive() && keyboard.version()>=3 {keyboard.release();}}
        if let Some(seat)=self.state.seat.take(){if seat.is_alive() && seat.version()>=5 {seat.release();}}
        if let Some(manager)=self.state.manager.take(){if manager.is_alive(){manager.destroy();}}
        let _=self.connection.flush();
    }
}
impl Dispatch<wl_registry::WlRegistry,()> for State {
    fn event(state:&mut Self,registry:&wl_registry::WlRegistry,event:wl_registry::Event,_:&(),_:&Connection,qh:&QueueHandle<Self>) {
        if let wl_registry::Event::Global{name,interface,version}=event {
            if interface==manager::ZwpKeyboardShortcutsInhibitManagerV1::interface().name {
                state.manager=Some(registry.bind(name,1,qh,()));
            } else if interface==wl_seat::WlSeat::interface().name && state.seat.is_none() {
                state.seat=Some(registry.bind(name,version.min(7),qh,()));
            }
        }
    }
}
impl Dispatch<wl_seat::WlSeat,()> for State {
    fn event(state:&mut Self,seat:&wl_seat::WlSeat,event:wl_seat::Event,_:&(),_:&Connection,qh:&QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities{capabilities:WEnum::Value(capabilities)}=event {
            if capabilities.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none(){state.keyboard=Some(seat.get_keyboard(qh,()));}
            if !capabilities.contains(wl_seat::Capability::Keyboard) {
                state.release();state.focused=false;
                if let Some(keyboard)=state.keyboard.take(){if keyboard.is_alive() && keyboard.version()>=3 {keyboard.release();}}
            }
        }
    }
}
impl Dispatch<wl_keyboard::WlKeyboard,()> for State {
    fn event(state:&mut Self,_:&wl_keyboard::WlKeyboard,event:wl_keyboard::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
        match event {
            wl_keyboard::Event::Enter{surface,keys,..}=>{
                state.release();state.focused=surface.id().protocol_id()==state.surface;
                state.down=keys.chunks_exact(4).filter_map(|v|secpar_host_linux::input::virtual_key(u32::from_ne_bytes(v.try_into().unwrap()))).collect();
            }
            wl_keyboard::Event::Keymap{format:WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),fd,size}=>{
                use std::os::unix::fs::FileExt;
                let mut text=vec![0;size as usize];
                if std::fs::File::from(fd).read_exact_at(&mut text,0).is_ok() {
                    state.keymap=String::from_utf8_lossy(&text).into_owned();
                    state.learn_layout();
                }
            }
            wl_keyboard::Event::Modifiers{group,..} if group!=state.group=>{state.group=group;state.learn_layout();}
            wl_keyboard::Event::Leave{..}=>{state.release();state.focused=false;state.down.clear();}
            wl_keyboard::Event::Key{key,state:WEnum::Value(key_state),..}=>{
                let Some(vk)=secpar_host_linux::input::virtual_key(key) else {return};
                let down=key_state==wl_keyboard::KeyState::Pressed;
                if down {state.down.insert(vk);}else{state.down.remove(&vk);}
                // Only the last key pressed repeats, as in every Wayland and X11 client.
                if down || state.repeat.key.is_some_and(|(held,_)|held==vk) {state.repeat.key=None;}
                if state.wanted && state.active && state.focused {
                    let filter=state.filter.get_or_insert_with(||Filter::new(state.escape,true,[]));
                    let verdict=filter.key(vk,down);
                    if down && state.repeat.rate>0 && repeats(vk) && verdict.send.contains(&(vk,true)) {
                        state.repeat.key=Some((vk,Instant::now()+state.repeat.delay));
                    }
                    state.out.extend(verdict.send.into_iter().map(|(vk,down)|Output::Key(vk,down)));
                    if let Some(action)=verdict.escape {state.out.push(Output::Escape(action));}
                }
            }
            wl_keyboard::Event::RepeatInfo{rate,delay}=>{
                state.repeat.rate=u32::try_from(rate).unwrap_or(0);
                state.repeat.delay=Duration::from_millis(u64::try_from(delay).unwrap_or(600));
                if state.repeat.rate==0 {state.repeat.key=None;}
            }
            _=>{}
        }
    }
}
impl Dispatch<manager::ZwpKeyboardShortcutsInhibitManagerV1,()> for State {
    fn event(_: &mut Self,_:&manager::ZwpKeyboardShortcutsInhibitManagerV1,_:manager::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {}
}
impl Dispatch<inhibitor::ZwpKeyboardShortcutsInhibitorV1,()> for State {
    fn event(state:&mut Self,proxy:&inhibitor::ZwpKeyboardShortcutsInhibitorV1,event:inhibitor::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
        if state.inhibitor_id.as_ref()!=Some(&proxy.id()) {return;}
        match event {
            inhibitor::Event::Active=>{
                state.active=true;state.release();
                state.filter=Some(Filter::new(state.escape,true,state.down.iter().copied()));
            }
            inhibitor::Event::Inactive=>{state.active=false;state.release();}
            _=>{}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_held_key_repeats_at_the_compositor_rate() {
        let start=Instant::now();
        let mut repeat=Repeat{rate:25,delay:Duration::from_millis(600),key:Some((0x25,start+Duration::from_millis(600)))};
        assert_eq!(repeat.due(start+Duration::from_millis(599)),None);
        assert_eq!(repeat.due(start+Duration::from_millis(600)),Some((0x25,1)));
        assert_eq!(repeat.due(start+Duration::from_millis(620)),None);
        assert_eq!(repeat.due(start+Duration::from_millis(681)),Some((0x25,2)));
    }
    #[test]
    fn a_stalled_frame_sends_a_few_repeats_not_a_flood() {
        let start=Instant::now();
        let mut repeat=Repeat{rate:25,delay:Duration::ZERO,key:Some((0x08,start))};
        assert_eq!(repeat.due(start+Duration::from_secs(5)),Some((0x08,4)));
        assert_eq!(repeat.due(start+Duration::from_secs(5)),None);
    }
    #[test]
    fn modifiers_do_not_repeat() {
        assert!(!repeats(0xA0) && !repeats(0x5B) && !repeats(0x14));
        assert!(repeats(0x25) && repeats(0x08) && repeats(0x41));
    }
}
