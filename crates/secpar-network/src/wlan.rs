//! Wi-Fi media streaming mode while a stream runs (Windows).
//!
//! Windows' WLAN service scans other channels in the background every minute or so; the card
//! leaves the channel for a few hundred milliseconds and a stream loses a burst of packets each
//! time. `wlan_intf_opcode_media_streaming_mode` keeps the card on its channel, and the setting
//! holds only while the handle that set it stays open, so the handle lives until the last stream
//! ends. Background scanning is also turned off where Windows allows it. Both are best effort:
//! a PC without Wi-Fi, or a refusal, changes nothing.
//!
//! The card forgets both settings when it resets: after sleep, when it joins another network or
//! roams to another access point. A laptop that sleeps at one place and wakes on another Wi-Fi
//! would then stream with background scans back on for the rest of the stream. So while a stream
//! holds the mode, it is checked every few seconds and switched back on where it went off, and
//! `diagnostics` gets a line each time that happens, plus the link's signal, rates and channel
//! every 30 s while a Wi-Fi link is up.
//!
//! Hosts and clients call [`hold`] once per stream; the mode ends when the last [`Hold`] drops.

/// Keeps media streaming mode on while alive.
pub struct Hold(());

impl Drop for Hold {
    fn drop(&mut self) {
        imp::release();
    }
}

/// Media streaming mode on (or kept on) for one more stream. `diagnostics` gets a line when it
/// is switched on, whenever it had to be switched back on, and the Wi-Fi link every 30 s.
pub fn hold(diagnostics: Option<fn(&str)>) -> Hold {
    imp::acquire(diagnostics);
    Hold(())
}

/// One line about a Wi-Fi link, as the diagnostics get it.
#[cfg_attr(not(windows), allow(dead_code))]
fn link_line(signal: u32, rx_kbps: u32, tx_kbps: u32, channel: Option<u32>) -> String {
    // Plain words and numbers only: the client's connect.log keeps nothing else.
    let channel = channel.map_or(String::new(), |c| format!(" channel {c}"));
    format!("wlan: signal {signal}/100 rx {} Mbps tx {} Mbps{channel}", rx_kbps / 1000, tx_kbps / 1000)
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid(u32, u16, u16, [u8; 8]);
    #[repr(C)]
    struct Interface {
        guid: Guid,
        description: [u16; 256],
        state: u32,
    }
    #[repr(C)]
    struct Interfaces {
        count: u32,
        index: u32,
        first: [Interface; 1],
    }

    #[link(name = "wlanapi")]
    extern "system" {
        fn WlanOpenHandle(client_version: u32, reserved: *mut c_void, negotiated: *mut u32, handle: *mut isize) -> u32;
        fn WlanCloseHandle(handle: isize, reserved: *mut c_void) -> u32;
        fn WlanEnumInterfaces(handle: isize, reserved: *mut c_void, list: *mut *mut Interfaces) -> u32;
        fn WlanSetInterface(handle: isize, guid: *const Guid, opcode: u32, size: u32, data: *const c_void, reserved: *mut c_void) -> u32;
        fn WlanQueryInterface(handle: isize, guid: *const Guid, opcode: u32, reserved: *mut c_void, size: *mut u32, data: *mut *mut c_void, value_type: *mut u32) -> u32;
        fn WlanFreeMemory(memory: *mut c_void);
    }

    /// WLAN_INTF_OPCODE values from wlanapi.h.
    const BACKGROUND_SCAN_ENABLED: u32 = 2;
    const MEDIA_STREAMING_MODE: u32 = 3;
    const CURRENT_CONNECTION: u32 = 7;
    const CHANNEL_NUMBER: u32 = 8;
    /// wlan_interface_state_connected
    const CONNECTED: u32 = 1;
    /// How often a held mode is checked, and how often the link is logged.
    const CHECK_EVERY: Duration = Duration::from_secs(5);
    const LINK_EVERY: Duration = Duration::from_secs(30);

    struct State {
        holders: usize,
        handle: Option<isize>,
        diagnostics: Option<fn(&str)>,
        /// Tells a checker thread that its hold ended and a later one owns the handle.
        generation: u64,
    }

    static STATE: Mutex<State> = Mutex::new(State { holders: 0, handle: None, diagnostics: None, generation: 0 });

    fn say(diagnostics: Option<fn(&str)>, line: &str) {
        match diagnostics {
            Some(d) => d(line),
            None => log::info!("{line}"),
        }
    }

    /// The adapters with their connection state.
    fn interfaces(handle: isize) -> Vec<(Guid, u32)> {
        let mut out = Vec::new();
        let mut list: *mut Interfaces = std::ptr::null_mut();
        // SAFETY: `list` is allocated by the WLAN API and freed with WlanFreeMemory below; the
        // entries are read inside the count it reports.
        unsafe {
            if WlanEnumInterfaces(handle, std::ptr::null_mut(), &mut list) == 0 && !list.is_null() {
                let count = (*list).count as usize;
                let first = std::ptr::addr_of!((*list).first) as *const Interface;
                for i in 0..count {
                    let entry = first.add(i);
                    out.push(((*entry).guid, (*entry).state));
                }
                WlanFreeMemory(list as *mut c_void);
            }
        }
        out
    }

    /// The bytes of one interface query, or None when Windows refuses it.
    fn query(handle: isize, guid: &Guid, opcode: u32) -> Option<Vec<u8>> {
        let (mut size, mut data, mut kind) = (0u32, std::ptr::null_mut::<c_void>(), 0u32);
        // SAFETY: out-parameters are valid; `data` holds `size` bytes until WlanFreeMemory.
        unsafe {
            if WlanQueryInterface(handle, guid, opcode, std::ptr::null_mut(), &mut size, &mut data, &mut kind) != 0 || data.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(data as *const u8, size as usize).to_vec();
            WlanFreeMemory(data);
            Some(bytes)
        }
    }

    fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
        bytes.get(at..at + 4).map(|b| u32::from_ne_bytes(b.try_into().unwrap()))
    }

    fn set(handle: isize, guid: &Guid, opcode: u32, value: u32) -> bool {
        // SAFETY: `value` outlives the call; the size matches a BOOL.
        unsafe { WlanSetInterface(handle, guid, opcode, 4, &value as *const u32 as *const c_void, std::ptr::null_mut()) == 0 }
    }

    /// Switches both settings on every adapter; returns how many took media streaming mode.
    fn tune_all(handle: isize) -> usize {
        let mut tuned = 0;
        for (guid, _) in interfaces(handle) {
            if set(handle, &guid, MEDIA_STREAMING_MODE, 1) {
                tuned += 1;
            }
            // May need administrator rights; refused silently otherwise.
            let _ = set(handle, &guid, BACKGROUND_SCAN_ENABLED, 0);
        }
        tuned
    }

    /// Connected adapters whose media streaming mode went off get it back. Returns how many.
    fn retune(handle: isize) -> usize {
        let mut fixed = 0;
        for (guid, state) in interfaces(handle) {
            if state != CONNECTED {
                continue;
            }
            let on = query(handle, &guid, MEDIA_STREAMING_MODE).and_then(|b| u32_at(&b, 0)).map(|v| v != 0);
            if on == Some(false) && set(handle, &guid, MEDIA_STREAMING_MODE, 1) {
                let _ = set(handle, &guid, BACKGROUND_SCAN_ENABLED, 0);
                fixed += 1;
            }
        }
        fixed
    }

    /// One line per connected adapter: signal, rates and channel.
    fn links(handle: isize) -> Vec<String> {
        let mut out = Vec::new();
        for (guid, state) in interfaces(handle) {
            if state != CONNECTED {
                continue;
            }
            // WLAN_CONNECTION_ATTRIBUTES: state, mode, profile name (256 UTF-16), then
            // WLAN_ASSOCIATION_ATTRIBUTES: SSID (4 + 32), BSS type, BSSID (6, padded to 8),
            // PHY type, PHY index, signal quality, rx rate, tx rate (kbps).
            let Some(c) = query(handle, &guid, CURRENT_CONNECTION) else { continue };
            let (Some(signal), Some(rx), Some(tx)) = (u32_at(&c, 576), u32_at(&c, 580), u32_at(&c, 584)) else { continue };
            let channel = query(handle, &guid, CHANNEL_NUMBER).and_then(|b| u32_at(&b, 0));
            out.push(super::link_line(signal, rx, tx, channel));
        }
        out
    }

    /// Runs while one hold lasts: puts the mode back after a reset and logs the link.
    fn check(generation: u64) {
        let mut logged = Instant::now();
        loop {
            std::thread::sleep(CHECK_EVERY);
            let state = STATE.lock().unwrap();
            let Some(handle) = state.handle.filter(|_| state.generation == generation) else { return };
            let diagnostics = state.diagnostics;
            let fixed = retune(handle);
            if fixed > 0 {
                say(diagnostics, &format!("wlan: streaming mode had reset on {fixed} adapter - sleep roam or new network - back on"));
            }
            if fixed > 0 || logged.elapsed() >= LINK_EVERY {
                logged = Instant::now();
                for line in links(handle) {
                    say(diagnostics, &line);
                }
            }
        }
    }

    pub(super) fn acquire(diagnostics: Option<fn(&str)>) {
        let mut state = STATE.lock().unwrap();
        state.holders += 1;
        if state.handle.is_some() {
            return;
        }
        let (mut negotiated, mut handle) = (0u32, 0isize);
        // SAFETY: out-parameters are valid; the handle is closed in `release`.
        if unsafe { WlanOpenHandle(2, std::ptr::null_mut(), &mut negotiated, &mut handle) } != 0 {
            return; // no WLAN service: no Wi-Fi to tune
        }
        let tuned = tune_all(handle);
        if tuned > 0 {
            say(diagnostics, &format!("wlan: media streaming mode on for {tuned} Wi-Fi adapter(s)"));
            for line in links(handle) {
                say(diagnostics, &line);
            }
        }
        state.handle = Some(handle);
        state.diagnostics = diagnostics;
        state.generation += 1;
        // Only a PC with Wi-Fi needs the checks.
        if tuned > 0 {
            let generation = state.generation;
            let _ = std::thread::Builder::new().name("wlan-check".into()).spawn(move || check(generation));
        }
    }

    pub(super) fn release() {
        let mut state = STATE.lock().unwrap();
        state.holders = state.holders.saturating_sub(1);
        if state.holders == 0 {
            if let Some(handle) = state.handle.take() {
                // Closing the handle ends media streaming mode; background scanning comes back
                // with it (Windows restores it when the setting's owner goes away).
                // SAFETY: the handle came from WlanOpenHandle and is closed once.
                unsafe { WlanCloseHandle(handle, std::ptr::null_mut()) };
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub(super) fn acquire(_: Option<fn(&str)>) {}
    pub(super) fn release() {}
}

#[cfg(test)]
mod tests {
    /// Holding and dropping works on any PC, with or without Wi-Fi.
    #[test]
    fn holds_nest_and_release() {
        let a = super::hold(None);
        let b = super::hold(None);
        drop(a);
        drop(b);
        let _c = super::hold(None);
    }

    #[test]
    fn link_lines_read_well() {
        assert_eq!(super::link_line(78, 866_700, 650_000, Some(36)), "wlan: signal 78/100 rx 866 Mbps tx 650 Mbps channel 36");
        assert_eq!(super::link_line(40, 72_000, 72_000, Some(6)), "wlan: signal 40/100 rx 72 Mbps tx 72 Mbps channel 6");
        assert_eq!(super::link_line(40, 72_000, 72_000, None), "wlan: signal 40/100 rx 72 Mbps tx 72 Mbps");
    }
}
