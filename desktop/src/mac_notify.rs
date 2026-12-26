//! System notifications on a Mac, for requests that arrive while the window is hidden. macOS may
//! refuse them to an app without Apple's signature; a script shows a plain one then.
use crate::{account::Answer, alerts::Alert};
use std::{collections::HashMap, sync::{atomic::{AtomicU8, Ordering}, Mutex, OnceLock}};
use tokio::sync::mpsc::Sender;

type Answers = Sender<crate::account::Command>;

/// The requests on screen, by id, with the two answers each takes.
fn open() -> &'static Mutex<HashMap<String, (Answer, Answer, Answers)>> {
    static OPEN: OnceLock<Mutex<HashMap<String, (Answer, Answer, Answers)>>> = OnceLock::new();
    OPEN.get_or_init(Default::default)
}

/// What a click on `action` answers, once. A click on the notification itself only opens Secpar.
fn answered(id: &str, action: &str) -> Option<(Answers, crate::account::Command)> {
    let answer = Answer::parse(action)?;
    let mut open = open().lock().unwrap();
    let (yes, no, _) = open.get(id)?;
    if answer != *yes && answer != *no { return None; }
    let (.., answers) = open.remove(id)?;
    Some((answers, crate::account::Command::Answer(answer, id.into())))
}

pub fn show(alert: Alert, answers: Answers) {
    open().lock().unwrap().insert(alert.id.clone(), (alert.yes, alert.no, answers));
    post(alert.id, alert.title, alert.body, Some((alert.yes, alert.no)));
}
pub fn plain(title: &str, body: &str) {
    static NEXT: AtomicU8 = AtomicU8::new(0);
    post(format!("notice-{}", NEXT.fetch_add(1, Ordering::Relaxed)), title.into(), body.into(), None);
}
pub fn clear(id: &str) {
    open().lock().unwrap().remove(id);
    #[cfg(target_os = "macos")]
    center::clear(id);
}

/// osascript's arguments. The texts are arguments of the script, never part of it.
fn script(title: &str, body: &str) -> Vec<String> {
    let title = if title == "Secpar" { title.into() } else { format!("Secpar: {title}") };
    ["-e", "on run argv", "-e", "display notification (item 2 of argv) with title (item 1 of argv)", "-e", "end run"]
        .into_iter().map(String::from).chain([title, body.into()]).collect()
}
fn by_script(title: &str, body: &str) {
    let _ = std::process::Command::new("/usr/bin/osascript").args(script(title, body))
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
}

#[cfg(not(target_os = "macos"))]
fn post(_id: String, title: String, body: String, _answers: Option<(Answer, Answer)>) { by_script(&title, &body); }

#[cfg(target_os = "macos")]
fn post(id: String, title: String, body: String, answers: Option<(Answer, Answer)>) {
    // Off the caller's thread: asking for permission and the script both take their time.
    std::thread::spawn(move || {
        if !center::usable() { return by_script(&title, &body); }
        center::ask(move |allowed| match allowed {
            center::Allowed::Yes => center::post(&id, &title, &body, answers),
            center::Allowed::SwitchedOff => {}
            // Not from the system's thread: the script takes a moment.
            center::Allowed::Refused => { std::thread::spawn(move || by_script(&title, &body)); }
        });
    });
}

#[cfg(target_os = "macos")]
mod center {
    use crate::account::Answer;
    use block2::{Block, RcBlock};
    use objc2::{class, define_class, msg_send, rc::{autoreleasepool, Retained}, runtime::{AnyClass, AnyObject, Bool, NSObject}, ClassType};
    use std::{cell::RefCell, sync::{Once, OnceLock}};

    #[link(name = "UserNotifications", kind = "framework")]
    extern "C" {}

    const ALERT_AND_SOUND: usize = 1 << 1 | 1 << 2;
    const DENIED: isize = 1;

    pub enum Allowed { Yes, SwitchedOff, Refused }

    fn string(text: &str) -> Retained<AnyObject> {
        // SAFETY: the bytes live through the call, which copies them; valid UTF-8 always makes a string.
        unsafe {
            let new: *mut AnyObject = msg_send![class!(NSString), alloc];
            let new: *mut AnyObject = msg_send![new, initWithBytes: text.as_ptr().cast::<std::ffi::c_void>(), length: text.len(), encoding: 4usize];
            Retained::from_raw(new).expect("a string")
        }
    }
    /// SAFETY: `s` is an NSString.
    unsafe fn text(s: *mut AnyObject) -> String {
        if s.is_null() { return String::new(); }
        let bytes: *const std::ffi::c_char = msg_send![s, UTF8String];
        if bytes.is_null() { String::new() } else { std::ffi::CStr::from_ptr(bytes).to_string_lossy().into_owned() }
    }

    /// Outside an app bundle, asking for the notification center ends the process.
    pub fn usable() -> bool {
        // SAFETY: plain property reads on the main bundle.
        autoreleasepool(|_| unsafe {
            let bundle: *mut AnyObject = msg_send![class!(NSBundle), mainBundle];
            if bundle.is_null() { return false; }
            let id: *mut AnyObject = msg_send![bundle, bundleIdentifier];
            let path: *mut AnyObject = msg_send![bundle, bundlePath];
            !id.is_null() && text(path).ends_with(".app") && AnyClass::get(c"UNUserNotificationCenter").is_some()
        })
    }
    fn center() -> *mut AnyObject {
        // SAFETY: only after usable().
        unsafe { msg_send![class!(UNUserNotificationCenter), currentNotificationCenter] }
    }

    define_class!(
        // SAFETY: NSObject has no subclassing rules, and the class has no state.
        #[unsafe(super(NSObject))]
        #[name = "SecparNotifications"]
        struct Delegate;
        impl Delegate {
            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn clicked(&self, _center: &AnyObject, response: &AnyObject, done: &Block<dyn Fn()>) {
                // SAFETY: the response's own properties, all NSStrings at the end.
                let answered = unsafe {
                    let action: *mut AnyObject = msg_send![response, actionIdentifier];
                    let notification: *mut AnyObject = msg_send![response, notification];
                    let request: *mut AnyObject = msg_send![notification, request];
                    let id: *mut AnyObject = msg_send![request, identifier];
                    super::answered(&text(id), &text(action))
                };
                if let Some((answers, command)) = answered {
                    std::thread::spawn(move || { let _ = answers.blocking_send(command); });
                }
                done.call(());
            }
        }
    );

    /// The buttons of each kind of request, and who hears about them.
    fn prepare() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| autoreleasepool(|_| unsafe {
            // SAFETY: UserNotifications calls as documented (macOS 10.14). The delegate is held weakly
            // by the center and kept for good here.
            let delegate: Retained<Delegate> = msg_send![Delegate::class(), new];
            let _: () = msg_send![center(), setDelegate: &*delegate];
            std::mem::forget(delegate);
            let empty: *mut AnyObject = msg_send![class!(NSArray), array];
            let categories: *mut AnyObject = msg_send![class!(NSMutableSet), set];
            for (yes, no) in [(Answer::AcceptFriend, Answer::DeclineFriend), (Answer::AllowConnection, Answer::DenyConnection)] {
                let actions: *mut AnyObject = msg_send![class!(NSMutableArray), array];
                for answer in [yes, no] {
                    let action: *mut AnyObject = msg_send![class!(UNNotificationAction), actionWithIdentifier: &*string(answer.code()), title: &*string(answer.label()), options: 0usize];
                    let _: () = msg_send![actions, addObject: action];
                }
                let category: *mut AnyObject = msg_send![class!(UNNotificationCategory), categoryWithIdentifier: &*string(yes.code()), actions: actions, intentIdentifiers: empty, options: 0usize];
                let _: () = msg_send![categories, addObject: category];
            }
            let _: () = msg_send![center(), setNotificationCategories: categories];
        }));
    }

    /// Asks once; after that macOS answers by itself.
    pub fn ask(then: impl FnOnce(Allowed) + Send + 'static) {
        prepare();
        let then = RefCell::new(Some(then));
        let asked = RcBlock::new(move |granted: Bool, _error: *mut AnyObject| {
            let Some(then) = then.borrow_mut().take() else { return };
            if granted.as_bool() { return then(Allowed::Yes); }
            let then = RefCell::new(Some(then));
            let settings = RcBlock::new(move |settings: *mut AnyObject| {
                let Some(then) = then.borrow_mut().take() else { return };
                // SAFETY: a UNNotificationSettings, whose status is an NSInteger.
                let status: isize = unsafe { msg_send![settings, authorizationStatus] };
                static SAID: OnceLock<()> = OnceLock::new();
                SAID.get_or_init(|| secpar_client::connlog::note("app", "notifications", &format!("not allowed, status {status}"), 0));
                then(if status == DENIED { Allowed::SwitchedOff } else { Allowed::Refused });
            });
            // SAFETY: a block with one object; the system keeps it until it has run.
            unsafe { let _: () = msg_send![center(), getNotificationSettingsWithCompletionHandler: &*settings]; }
        });
        // SAFETY: a block with a BOOL and an NSError; the system keeps it until it has run.
        unsafe { let _: () = msg_send![center(), requestAuthorizationWithOptions: ALERT_AND_SOUND, completionHandler: &*asked]; }
    }

    pub fn post(id: &str, title: &str, body: &str, answers: Option<(Answer, Answer)>) {
        // SAFETY: UserNotifications calls as documented (macOS 10.14); no trigger means at once, and
        // the completion handler may be nil.
        autoreleasepool(|_| unsafe {
            let content: Retained<AnyObject> = msg_send![class!(UNMutableNotificationContent), new];
            let _: () = msg_send![&content, setTitle: &*string(title)];
            let _: () = msg_send![&content, setBody: &*string(body)];
            if let Some((yes, _)) = answers {
                let sound: *mut AnyObject = msg_send![class!(UNNotificationSound), defaultSound];
                let _: () = msg_send![&content, setSound: sound];
                let _: () = msg_send![&content, setCategoryIdentifier: &*string(yes.code())];
            }
            let none: *mut AnyObject = std::ptr::null_mut();
            let request: *mut AnyObject = msg_send![class!(UNNotificationRequest), requestWithIdentifier: &*string(id), content: &*content, trigger: none];
            let _: () = msg_send![center(), addNotificationRequest: request, withCompletionHandler: None::<&Block<dyn Fn(*mut AnyObject)>>];
        });
    }

    pub fn clear(id: &str) {
        if !usable() { return; }
        // SAFETY: an array of one NSString.
        autoreleasepool(|_| unsafe {
            let ids: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: &*string(id)];
            let _: () = msg_send![center(), removePendingNotificationRequestsWithIdentifiers: ids];
            let _: () = msg_send![center(), removeDeliveredNotificationsWithIdentifiers: ids];
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_counts_once_and_only_for_its_kind() {
        let (answers, _kept) = tokio::sync::mpsc::channel(1);
        open().lock().unwrap().insert("r1".into(), (Answer::AcceptFriend, Answer::DeclineFriend, answers));
        assert!(answered("r1", "com.apple.UNNotificationDefaultActionIdentifier").is_none());
        assert!(answered("r1", "allow").is_none(), "that answers a connection, not a friend");
        assert!(answered("r2", "accept").is_none());
        assert!(matches!(answered("r1", "accept"), Some((_, crate::account::Command::Answer(Answer::AcceptFriend, id))) if id == "r1"));
        assert!(answered("r1", "accept").is_none(), "a second click");
    }

    #[test]
    fn the_script_never_holds_the_texts() {
        let args = script("Friend request", "\" & (do shell script \"id\") & \"");
        let end = args.iter().position(|a| a == "end run").unwrap();
        assert_eq!(args[end + 1..], ["Secpar: Friend request", "\" & (do shell script \"id\") & \""]);
        assert!(args[..end].iter().all(|a| !a.contains("Friend")));
    }
}
