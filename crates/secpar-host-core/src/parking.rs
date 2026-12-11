//! A running stream outlives its control connection for a few seconds. The video and input travel
//! on their own UDP path, so a relay or Wi-Fi blip on the control connection used to end a stream
//! that was still flowing, and the device had to start a new one (owner, 2026-12-11). Each host
//! parks what the stream needs here by device; the same device's next session takes it back.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

/// How long a parked stream waits for its device. Clients ride out the same twenty seconds.
pub const PARK: Duration = Duration::from_secs(20);

/// Parked streams of one kind, by device.
pub struct Parking<T: Send + 'static> {
    slots: Mutex<HashMap<String, (u64, T)>>,
    next: std::sync::atomic::AtomicU64,
}

impl<T: Send + 'static> Default for Parking<T> {
    fn default() -> Self {
        Parking { slots: Mutex::new(HashMap::new()), next: std::sync::atomic::AtomicU64::new(1) }
    }
}

impl<T: Send + 'static> Parking<T> {
    /// Keeps `value` for `device` for `wait`; `expire` gets it if nobody took it by then. A value
    /// parked earlier for the same device (a device has one stream) expires at once.
    pub fn park(&'static self, device: &str, value: T, wait: Duration, expire: impl Fn(T) + Send + Sync + 'static) {
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let old = self.slots.lock().unwrap().insert(device.to_string(), (id, value));
        let expire = std::sync::Arc::new(expire);
        if let Some((_, old)) = old {
            expire(old);
        }
        let device = device.to_string();
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            let gone = {
                let mut slots = self.slots.lock().unwrap();
                if slots.get(&device).is_some_and(|(i, _)| *i == id) { slots.remove(&device) } else { None }
            };
            if let Some((_, v)) = gone {
                expire(v);
            }
        });
    }

    /// The device's parked stream, if it is still waiting.
    pub fn take(&self, device: &str) -> Option<T> {
        self.slots.lock().unwrap().remove(device).map(|(_, v)| v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::OnceLock;

    #[test]
    fn taken_in_time_or_expired() {
        static P: OnceLock<Parking<u32>> = OnceLock::new();
        static EXPIRED: AtomicUsize = AtomicUsize::new(0);
        let p = P.get_or_init(Parking::default);
        p.park("a", 1, Duration::from_millis(50), |_| { EXPIRED.fetch_add(1, Ordering::SeqCst); });
        assert_eq!(p.take("a"), Some(1));
        assert_eq!(p.take("a"), None);
        p.park("b", 2, Duration::from_millis(50), |_| { EXPIRED.fetch_add(1, Ordering::SeqCst); });
        // a second stream for the same device ends the first at once
        p.park("b", 3, Duration::from_millis(50), |_| { EXPIRED.fetch_add(1, Ordering::SeqCst); });
        assert_eq!(EXPIRED.load(Ordering::SeqCst), 1);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(EXPIRED.load(Ordering::SeqCst), 2);
        assert_eq!(p.take("b"), None);
    }
}
