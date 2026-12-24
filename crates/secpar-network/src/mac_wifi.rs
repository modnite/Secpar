//! What a Mac's own Wi-Fi says about itself. macOS 14.4 dropped the `airport` tool; CoreWLAN gives
//! the signal and the rate without asking the person for anything (only names need Location).

/// One reading of the Wi-Fi in use.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Reading {
    pub signal: i64,
    pub noise: i64,
    pub tx_mbps: f64,
    pub channel: i64,
    /// CWChannelBand: 1 is 2.4 GHz, 2 is 5 GHz, 3 is 6 GHz.
    pub band: i64,
}
#[cfg(any(target_os = "macos", test))]
impl Reading {
    /// "Wi-Fi en0, signal -58 dBm, ...". None when the Wi-Fi isn't connected: it then reads zero.
    pub(crate) fn line(&self, name: &str) -> Option<String> {
        if self.signal >= 0 {
            return None;
        }
        let mut parts = vec![format!("Wi-Fi {name}, signal {} dBm", self.signal)];
        if self.noise < 0 { parts.push(format!("noise {} dBm", self.noise)); }
        if self.tx_mbps > 0. { parts.push(format!("tx {:.0} Mbps", self.tx_mbps)); }
        if self.channel > 0 { parts.push(format!("channel {}", self.channel)); }
        if let Some(band) = match self.band { 1 => Some("2.4 GHz"), 2 => Some("5 GHz"), 3 => Some("6 GHz"), _ => None } { parts.push(band.into()); }
        Some(parts.join(", "))
    }
}

/// Whether `ifconfig awdl0` shows an AirDrop radio that is up.
#[cfg(any(target_os = "macos", test))]
fn is_up(text: &str) -> bool {
    let flags = text.lines().next().and_then(|l| l.split_once('<')).and_then(|(_, r)| r.split_once('>')).map_or("", |(f, _)| f);
    flags.split(',').any(|f| f == "UP") && !text.contains("status: inactive")
}

/// Whether the AirDrop radio is up. Asks a tool, so not on a stream's own thread.
pub fn awdl_up() -> bool {
    #[cfg(target_os = "macos")]
    return std::process::Command::new("ifconfig").arg("awdl0").output().is_ok_and(|o| is_up(&String::from_utf8_lossy(&o.stdout)));
    #[cfg(not(target_os = "macos"))]
    false
}

#[cfg(target_os = "macos")]
pub(crate) use imp::read;

#[cfg(target_os = "macos")]
mod imp {
    use super::Reading;
    use std::ffi::{c_char, c_void, CStr};
    type Id = *mut c_void;

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> Id;
        fn sel_registerName(name: *const c_char) -> Id;
        fn objc_msgSend();
        fn objc_autoreleasePoolPush() -> Id;
        fn objc_autoreleasePoolPop(pool: Id);
    }
    #[link(name = "CoreWLAN", kind = "framework")]
    unsafe extern "C" {}

    /// Sends a message without arguments that answers with a `T`.
    /// SAFETY: `to` is null or an object, and the method's answer must be a `T`: a pointer, an
    /// integer or a double, which this one entry point returns on both kinds of Mac.
    unsafe fn ask<T: Default>(to: Id, method: &CStr) -> T {
        unsafe {
            let sel = sel_registerName(method.as_ptr());
            let responds: unsafe extern "C" fn(Id, Id, Id) -> i8 = std::mem::transmute(objc_msgSend as *const ());
            if to.is_null() || responds(to, sel_registerName(c"respondsToSelector:".as_ptr()), sel) == 0 {
                return T::default();
            }
            let send: unsafe extern "C" fn(Id, Id) -> T = std::mem::transmute(objc_msgSend as *const ());
            send(to, sel)
        }
    }
    /// A pointer that starts out null.
    #[repr(transparent)]
    struct Object(Id);
    impl Default for Object {
        fn default() -> Self {
            Object(std::ptr::null_mut())
        }
    }

    /// The Wi-Fi interface called `name`. None when the Mac's Wi-Fi has another name or none.
    pub(crate) fn read(name: &str) -> Option<Reading> {
        // SAFETY: the types follow CWWiFiClient.h, CWInterface.h and CWChannel.h; everything asked
        // for lives until the pool goes, and the text is copied before that.
        unsafe {
            let pool = objc_autoreleasePoolPush();
            let client: Object = ask(objc_getClass(c"CWWiFiClient".as_ptr()), c"sharedWiFiClient");
            let wifi: Object = ask(client.0, c"interface");
            let own: Object = ask(wifi.0, c"interfaceName");
            let text: Object = ask(own.0, c"UTF8String");
            let same = !text.0.is_null() && CStr::from_ptr(text.0 as *const c_char).to_bytes() == name.as_bytes();
            let reading = same.then(|| {
                let channel: Object = ask(wifi.0, c"wlanChannel");
                Reading {
                    signal: ask::<isize>(wifi.0, c"rssiValue") as i64,
                    noise: ask::<isize>(wifi.0, c"noiseMeasurement") as i64,
                    tx_mbps: ask::<f64>(wifi.0, c"transmitRate"),
                    channel: ask::<isize>(channel.0, c"channelNumber") as i64,
                    band: ask::<isize>(channel.0, c"channelBand") as i64,
                }
            });
            objc_autoreleasePoolPop(pool);
            reading
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_makes_one_line() {
        let r = Reading { signal: -58, noise: -92, tx_mbps: 866.6, channel: 44, band: 2 };
        assert_eq!(r.line("en0").as_deref(), Some("Wi-Fi en0, signal -58 dBm, noise -92 dBm, tx 867 Mbps, channel 44, 5 GHz"));
        assert_eq!(Reading { noise: 0, tx_mbps: 0., channel: 0, band: 0, ..r.clone() }.line("en1").as_deref(), Some("Wi-Fi en1, signal -58 dBm"));
        assert_eq!(Reading { signal: 0, ..r }.line("en0"), None, "not connected");
    }

    #[test]
    fn the_airdrop_radio_is_up_or_not() {
        let up = "awdl0: flags=8843<UP,BROADCAST,RUNNING,SIMPLEX,MULTICAST> mtu 1500\n\tmedia: autoselect\n\tstatus: active\n";
        assert!(is_up(up));
        assert!(!is_up(&up.replace("status: active", "status: inactive")));
        assert!(!is_up("awdl0: flags=8802<BROADCAST,SIMPLEX,MULTICAST> mtu 1500\n"));
        assert!(!is_up(""), "no such interface");
    }
}
