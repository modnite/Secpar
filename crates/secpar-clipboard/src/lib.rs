//! Text clipboard bridge. OS calls run off the UI/stream thread and only while
//! the caller owns an active sharing session. Initial contents are never sent.
use std::{sync::{Arc, atomic::{AtomicBool,Ordering},mpsc},time::Duration};
pub const MAX_TEXT: usize = 1_000_000;
/// Reads after one change that finds no text: a copying app clears the clipboard before it writes.
const LOOKS: u8 = 7;
pub fn valid(text:&str)->bool {text.len()<=MAX_TEXT}

pub enum Event { Text(String), Unavailable }
pub struct Bridge {
    write: mpsc::SyncSender<String>,
    read: mpsc::Receiver<Event>,
    live: Arc<AtomicBool>,
    secrets: Arc<AtomicBool>,
}
/// The OS clipboard as this crate uses it. Only `arboard` by default; a
/// stand-in lets a test run without touching the real clipboard.
pub trait Backend: Send+'static {
    fn read(&mut self)->Option<String>;
    /// Whether the clipboard may have changed since the last call. False skips the read.
    fn changed(&mut self)->bool {true}
    fn write(&mut self,text:&str)->bool;
    /// Whether a password manager marked what is there now as secret.
    fn secret(&mut self)->bool {false}
}
impl Backend for arboard::Clipboard {
    fn read(&mut self)->Option<String> {self.get_text().ok()}
    fn write(&mut self,text:&str)->bool {self.set_text(text).is_ok()}
    #[cfg(windows)]
    fn secret(&mut self)->bool {windows_secret()}
}
/// The formats password managers and browsers add so that clipboard tools leave a password alone.
#[cfg(windows)]
fn windows_secret()->bool {
    #[link(name="user32")]
    extern "system" {
        fn RegisterClipboardFormatW(name:*const u16)->u32;
        fn IsClipboardFormatAvailable(format:u32)->i32;
    }
    ["ExcludeClipboardContentFromMonitorProcessing","Clipboard Viewer Ignore"].iter().any(|name| {
        let name:Vec<u16>=name.encode_utf16().chain([0]).collect();
        // SAFETY: a null-terminated name; neither call needs the clipboard open.
        unsafe {let format=RegisterClipboardFormatW(name.as_ptr());format!=0 && IsClipboardFormatAvailable(format)!=0}
    })
}
/// macOS counts clipboard changes. Asking for the count reads nothing, so text is only read after a
/// real change, not at every look.
#[cfg(target_os="macos")]
mod mac {
    use std::ffi::{c_char,c_void};
    #[link(name="AppKit",kind="framework")]
    extern "C" {}
    #[link(name="objc")]
    extern "C" {
        fn objc_getClass(name:*const c_char)->*mut c_void;
        fn sel_registerName(name:*const c_char)->*mut c_void;
        fn objc_msgSend();
    }
    pub struct Clipboard {text:arboard::Clipboard,count:Option<isize>}
    impl Clipboard {
        pub fn new()->Result<Self,()> {Ok(Self{text:arboard::Clipboard::new().map_err(|_|())?,count:None})}
    }
    fn change_count()->Option<isize> {
        // SAFETY: both messages take no arguments and are cast to their real signatures. The
        // general pasteboard is one object that lives as long as the process.
        unsafe {
            let class=objc_getClass(c"NSPasteboard".as_ptr());
            if class.is_null() {return None;}
            let object:extern "C" fn(*mut c_void,*mut c_void)->*mut c_void=std::mem::transmute(objc_msgSend as *const ());
            let number:extern "C" fn(*mut c_void,*mut c_void)->isize=std::mem::transmute(objc_msgSend as *const ());
            let board=object(class,sel_registerName(c"generalPasteboard".as_ptr()));
            (!board.is_null()).then(||number(board,sel_registerName(c"changeCount".as_ptr())))
        }
    }
    /// The marks of nspasteboard.org, which password managers and Apple's own Passwords app use.
    fn marked_secret()->bool {
        // SAFETY: as above; the names are plain C strings, and the strings and the list made here
        // belong to the pool, which ends with this function.
        unsafe {
            let (pasteboard,strings,pools)=(objc_getClass(c"NSPasteboard".as_ptr()),objc_getClass(c"NSString".as_ptr()),objc_getClass(c"NSAutoreleasePool".as_ptr()));
            if pasteboard.is_null()||strings.is_null()||pools.is_null() {return false;}
            let object:extern "C" fn(*mut c_void,*mut c_void)->*mut c_void=std::mem::transmute(objc_msgSend as *const ());
            let string:extern "C" fn(*mut c_void,*mut c_void,*const c_char)->*mut c_void=std::mem::transmute(objc_msgSend as *const ());
            let contains:extern "C" fn(*mut c_void,*mut c_void,*mut c_void)->u8=std::mem::transmute(objc_msgSend as *const ());
            let pool=object(pools,sel_registerName(c"new".as_ptr()));
            let types=object(object(pasteboard,sel_registerName(c"generalPasteboard".as_ptr())),sel_registerName(c"types".as_ptr()));
            let secret=!types.is_null() && [c"org.nspasteboard.ConcealedType",c"com.agilebits.onepassword"].iter().any(|name| {
                contains(types,sel_registerName(c"containsObject:".as_ptr()),string(strings,sel_registerName(c"stringWithUTF8String:".as_ptr()),name.as_ptr()))!=0
            });
            object(pool,sel_registerName(c"drain".as_ptr()));
            secret
        }
    }
    impl super::Backend for Clipboard {
        fn secret(&mut self)->bool {marked_secret()}
        fn read(&mut self)->Option<String> {super::Backend::read(&mut self.text)}
        fn write(&mut self,text:&str)->bool {super::Backend::write(&mut self.text,text)}
        fn changed(&mut self)->bool {
            let now=change_count();
            now.is_none() || std::mem::replace(&mut self.count,now)!=now
        }
    }
}
impl Bridge {
    #[cfg(not(target_os="macos"))]
    pub fn start()->Self {Self::spawn(||arboard::Clipboard::new().map_err(|_|()))}
    #[cfg(target_os="macos")]
    pub fn start()->Self {Self::spawn(mac::Clipboard::new)}
    /// Like `start`, on a clipboard the caller supplies instead of the OS one.
    pub fn on<B:Backend>(open:impl FnOnce()->Result<B,()>+Send+'static)->Self {Self::spawn(open)}
    fn spawn<B:Backend>(open:impl FnOnce()->Result<B,()>+Send+'static)->Self {
        let (write,commands)=mpsc::sync_channel::<String>(4);
        let (events,read)=mpsc::sync_channel(2);
        let live=Arc::new(AtomicBool::new(true));let running=live.clone();
        let secrets=Arc::new(AtomicBool::new(false));let share_secrets=secrets.clone();
        std::thread::spawn(move||{
            let Ok(mut backend)=open()else{let _=events.try_send(Event::Unavailable);return};
            // What was on the clipboard when sharing began is the baseline and is never sent.
            // An empty or non-text clipboard is a baseline too: before, a failed first read left
            // the bridge unseeded, so the first real copy was swallowed as the baseline and
            // nothing went across until the other side copied something first.
            // A read can also fail for a moment while another app holds the clipboard (Windows),
            // so try a few times before settling on "empty".
            let mut last=None;
            // The baseline read below covers what is there now.
            backend.changed();
            let mut looks=0;
            for attempt in 0..3 {
                if let Some(text)=backend.read() {last=valid(&text).then_some(text);break;}
                if attempt<2 {std::thread::sleep(Duration::from_millis(40));}
            }
            while running.load(Ordering::Acquire) {
                match commands.recv_timeout(Duration::from_millis(150)) {
                    Ok(text)=>{
                        if !running.load(Ordering::Acquire){break;}
                        if backend.write(&text){last=Some(text);}
                        else{let _=events.try_send(Event::Unavailable);}
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected)=>break,
                    Err(mpsc::RecvTimeoutError::Timeout)=>{},
                }
                if !running.load(Ordering::Acquire){break;}
                if backend.changed() {looks=LOOKS;}
                if looks==0 {continue;}
                looks-=1;
                if let Some(text)=backend.read() {
                    looks=0;
                    // After the read, so the mark belongs to this text or a newer one, never an older.
                    if !share_secrets.load(Ordering::Acquire) && backend.secret() {
                        last=valid(&text).then_some(text);
                        continue;
                    }
                    if valid(&text) && last.as_ref()!=Some(&text) {
                        // A full queue: read and offered again next time.
                        if events.try_send(Event::Text(text.clone())).is_ok(){last=Some(text);}else{looks=1;}
                    }
                }
            }
        });
        Self {write,read,live,secrets}
    }
    /// Copies that a password manager marked are sent too.
    pub fn share_secrets(&self,on:bool) {self.secrets.store(on,Ordering::Release);}
    pub fn set(&self,text:String)->bool {valid(&text)&&self.write.try_send(text).is_ok()}
    pub fn poll(&self)->Option<Event> {self.read.try_recv().ok()}
}
impl Drop for Bridge {fn drop(&mut self){self.live.store(false,Ordering::Release);}}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    struct Fake(Arc<Mutex<String>>);
    impl Backend for Fake {
        fn read(&mut self)->Option<String>{Some(self.0.lock().unwrap().clone())}
        fn write(&mut self,text:&str)->bool{*self.0.lock().unwrap()=text.into();true}
    }
    fn wait(mut f:impl FnMut()->bool){let end=std::time::Instant::now()+Duration::from_secs(2);while !f(){assert!(std::time::Instant::now()<end);std::thread::sleep(Duration::from_millis(10));}}
    #[test] fn local_changes_remote_writes_and_echo_suppression() {
        let os=Arc::new(Mutex::new("Initial".into()));let other=os.clone();
        let (started,ready)=mpsc::channel();
        let bridge=Bridge::spawn(move||{started.send(()).unwrap();Ok(Fake(other))});
        ready.recv().unwrap();std::thread::sleep(Duration::from_millis(180));
        assert!(bridge.poll().is_none(),"Connecting must not export pre-existing clipboard");
        *os.lock().unwrap()="Local copy".into();
        wait(||matches!(bridge.poll(),Some(Event::Text(t)) if t=="Local copy"));
        assert!(bridge.set("Remote copy".into()));
        wait(||*os.lock().unwrap()=="Remote copy");
        std::thread::sleep(Duration::from_millis(180));
        assert!(bridge.poll().is_none(),"Remote write must not echo back");
        assert!(!bridge.set("x".repeat(MAX_TEXT+1)));
    }
    /// A clipboard that counts its changes, as macOS does.
    #[derive(Default)]
    struct Counted {text:Option<String>,count:u32,reads:u32}
    struct Counting(Arc<Mutex<Counted>>,Option<u32>);
    impl Backend for Counting {
        fn read(&mut self)->Option<String>{let mut c=self.0.lock().unwrap();c.reads+=1;c.text.clone()}
        fn write(&mut self,text:&str)->bool{let mut c=self.0.lock().unwrap();c.text=Some(text.into());c.count+=1;true}
        fn changed(&mut self)->bool{let now=Some(self.0.lock().unwrap().count);std::mem::replace(&mut self.1,now)!=now}
    }
    #[derive(Clone)]
    struct Marked(Arc<Mutex<(String,bool)>>);
    impl Backend for Marked {
        fn read(&mut self)->Option<String>{Some(self.0.lock().unwrap().0.clone())}
        fn write(&mut self,text:&str)->bool{self.0.lock().unwrap().0=text.into();true}
        fn secret(&mut self)->bool{self.0.lock().unwrap().1}
    }
    #[test] fn a_marked_password_stays_here_unless_allowed() {
        let board=Marked(Arc::new(Mutex::new(("before".into(),false))));let mine=board.clone();
        let bridge=Bridge::on(move||Ok(mine));
        std::thread::sleep(Duration::from_millis(100));
        *board.0.lock().unwrap()=("hunter2".into(),true);
        std::thread::sleep(Duration::from_millis(400));
        assert!(bridge.poll().is_none());
        *board.0.lock().unwrap()=("plain".into(),false);
        let mut got=None;wait(||{got=bridge.poll();got.is_some()});
        assert!(matches!(got,Some(Event::Text(t)) if t=="plain"));
        bridge.share_secrets(true);
        *board.0.lock().unwrap()=("hunter3".into(),true);
        let mut got=None;wait(||{got=bridge.poll();got.is_some()});
        assert!(matches!(got,Some(Event::Text(t)) if t=="hunter3"));
    }
    #[test] fn an_unchanged_clipboard_is_not_read_again() {
        let os=Arc::new(Mutex::new(Counted{text:Some("Initial".into()),..Default::default()}));let other=os.clone();
        let bridge=Bridge::spawn(move||Ok(Counting(other,None)));
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(os.lock().unwrap().reads,1,"only the baseline is read");
        assert!(bridge.poll().is_none());
        // The copying app clears first and writes a moment later.
        {let mut c=os.lock().unwrap();c.text=None;c.count+=1;}
        std::thread::sleep(Duration::from_millis(250));
        os.lock().unwrap().text=Some("Local copy".into());
        wait(||matches!(bridge.poll(),Some(Event::Text(t)) if t=="Local copy"));
        let reads=os.lock().unwrap().reads;
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(os.lock().unwrap().reads,reads);
        assert!(bridge.set("Remote copy".into()));
        wait(||os.lock().unwrap().text.as_deref()==Some("Remote copy"));
        std::thread::sleep(Duration::from_millis(400));
        assert!(bridge.poll().is_none(),"a remote write must not echo back");
    }
    /// An OS clipboard that starts empty (or holds a picture) gives no text on the first read.
    struct Empty(Arc<Mutex<Option<String>>>);
    impl Backend for Empty {
        fn read(&mut self)->Option<String>{self.0.lock().unwrap().clone()}
        fn write(&mut self,text:&str)->bool{*self.0.lock().unwrap()=Some(text.into());true}
    }
    #[test] fn first_copy_after_an_empty_clipboard_is_sent() {
        let os=Arc::new(Mutex::new(None));let other=os.clone();
        let bridge=Bridge::spawn(move||Ok(Empty(other)));
        std::thread::sleep(Duration::from_millis(300));
        assert!(bridge.poll().is_none());
        *os.lock().unwrap()=Some("First copy".into());
        wait(||matches!(bridge.poll(),Some(Event::Text(t)) if t=="First copy"));
    }
}
