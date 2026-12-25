//! Cmd+Q and Cmd+H while a stream has the keyboard. The menu takes them before the window does, so
//! they come off the menu for that time and go to the host. Quit and Hide stay in the menu.
use objc2::{class, msg_send, rc::{autoreleasepool, Retained}, runtime::AnyObject};

#[derive(Default)]
pub struct Menu {
    /// Menu items without their shortcut, and what it was.
    taken: Vec<(Retained<AnyObject>, Retained<AnyObject>)>,
    away: bool,
}
impl Menu {
    /// Only on the window's thread, like everything about menus.
    pub fn update(&mut self, away: bool) {
        if self.away == away { return; }
        self.away = away;
        if away { self.take(); } else { self.put_back(); }
    }
    fn take(&mut self) {
        // SAFETY: plain messages to live AppKit objects on the main thread. Missing menus are nil,
        // which answers every message with nil or zero.
        autoreleasepool(|_| unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let bar: *mut AnyObject = msg_send![app, mainMenu];
            let first: isize = if bar.is_null() { 0 } else { msg_send![bar, numberOfItems] };
            for i in 0..first {
                let title: *mut AnyObject = msg_send![bar, itemAtIndex: i];
                let menu: *mut AnyObject = msg_send![title, submenu];
                let count: isize = if menu.is_null() { 0 } else { msg_send![menu, numberOfItems] };
                for i in 0..count {
                    let item: *mut AnyObject = msg_send![menu, itemAtIndex: i];
                    let shortcut: Option<Retained<AnyObject>> = msg_send![item, keyEquivalent];
                    let Some(shortcut) = shortcut else { continue };
                    let length: usize = msg_send![&*shortcut, length];
                    if length == 0 { continue; }
                    let none: *mut AnyObject = msg_send![class!(NSString), string];
                    let _: () = msg_send![item, setKeyEquivalent: none];
                    if let Some(item) = Retained::retain(item) { self.taken.push((item, shortcut)); }
                }
            }
        });
    }
    fn put_back(&mut self) {
        for (item, shortcut) in self.taken.drain(..) {
            // SAFETY: both are retained menu objects, on the main thread.
            unsafe { let _: () = msg_send![&*item, setKeyEquivalent: &*shortcut]; }
        }
    }
}
