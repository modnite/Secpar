//! Virtual Xbox 360 controllers (ViGEmBus), one per phone pad id. The portable part
//! (`Pads`, `Bus`, `Target`, `Lingering`) lives in secpar-host-core and is shared with Linux.

pub use secpar_host_core::pad::*;
use std::sync::Arc;

/// The real bus: ViGEmBus. None when the driver isn't installed (then `pad` isn't advertised).
pub struct ViGEm(Arc<vigem_client::Client>);

impl ViGEm {
    pub fn connect() -> Option<Self> {
        vigem_client::Client::connect().ok().map(|c| ViGEm(Arc::new(c)))
    }
}

struct X360(vigem_client::Xbox360Wired<Arc<vigem_client::Client>>);

/// Whether virtual controllers can be created on this PC, and if not, why (shown in Hosting).
/// Checked live, so installing the driver needs no restart.
pub fn status() -> (bool, &'static str) {
    status_for(ViGEm::connect().is_some())
}

fn status_for(driver_found: bool) -> (bool, &'static str) {
    if driver_found {
        (true, "Gamepad ready")
    } else {
        (false, "Gamepad unavailable: the ViGEmBus driver is not installed")
    }
}

impl Bus for ViGEm {
    fn plug(&self, _id: u8, rumble: Rumble) -> Option<Box<dyn Target>> {
        let mut t = vigem_client::Xbox360Wired::new(self.0.clone(), vigem_client::TargetId::XBOX360_WIRED);
        t.plugin().ok()?;
        t.wait_ready().ok()?;
        // The notification thread ends by itself when the target is unplugged.
        if let Ok(n) = t.request_notification() {
            n.spawn_thread(move |_, x| rumble(x.large_motor, x.small_motor));
        }
        Some(Box::new(X360(t)))
    }
}

impl Target for X360 {
    fn update(&mut self, s: &PadState) -> bool {
        let g = vigem_client::XGamepad {
            buttons: vigem_client::XButtons { raw: s.btn },
            left_trigger: s.lt,
            right_trigger: s.rt,
            thumb_lx: s.lx,
            thumb_ly: s.ly,
            thumb_rx: s.rx,
            thumb_ry: s.ry,
        };
        // Like the official ViGEmClient: only a gone target is a failure. ERROR_NO_MORE_ITEMS (259)
        // just means no XInput reader has taken the previous report yet.
        !matches!(self.0.update(&g), Err(vigem_client::Error::NotPluggedIn | vigem_client::Error::WinError(5)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Default)]
    struct Log(Mutex<Vec<String>>);

    struct FakeBus(Arc<Log>);
    struct FakeTarget(u8, Arc<Log>);

    impl Bus for FakeBus {
        fn plug(&self, id: u8, _rumble: Rumble) -> Option<Box<dyn Target>> {
            self.0 .0.lock().unwrap().push(format!("plug {id}"));
            Some(Box::new(FakeTarget(id, self.0.clone())))
        }
    }
    impl Target for FakeTarget {
        fn update(&mut self, s: &PadState) -> bool {
            self.1 .0.lock().unwrap().push(format!("update {} {}", self.0, s.btn));
            true
        }
    }
    impl Drop for FakeTarget {
        fn drop(&mut self) {
            self.1 .0.lock().unwrap().push(format!("unplug {}", self.0));
        }
    }

    fn st(btn: u16) -> PadState {
        PadState { btn, lt: 0, rt: 0, lx: 0, ly: 0, rx: 0, ry: 0 }
    }

    fn rig() -> (Pads, Arc<Log>) {
        let log = Arc::new(Log::default());
        (Pads::new(Arc::new(FakeBus(log.clone())), Box::new(|_, _, _| {})), log)
    }

    #[test]
    fn ids_0_to_3_only() {
        let (mut p, _) = rig();
        for id in 0..4 {
            assert_eq!(p.pad(id, &st(1)), Ok(()));
        }
        assert_eq!(p.pad(4, &st(1)), Err("bad_request"));
        assert_eq!(p.pad(255, &st(1)), Err("bad_request"));
    }

    #[test]
    fn creates_once_updates_and_off_removes() {
        let (mut p, log) = rig();
        p.pad(1, &st(4096)).unwrap();
        p.pad(1, &st(0)).unwrap();
        p.off(1);
        p.off(1);
        p.pad(1, &st(2)).unwrap();
        assert_eq!(*log.0.lock().unwrap(), ["plug 1", "update 1 4096", "update 1 0", "unplug 1", "plug 1", "update 1 2"]);
    }

    #[tokio::test(start_paused = true)]
    async fn removed_5s_after_disconnect() {
        let (mut p, log) = rig();
        p.pad(0, &st(1)).unwrap();
        p.pad(2, &st(1)).unwrap();
        p.linger(Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(4900)).await;
        assert!(!log.0.lock().unwrap().iter().any(|l| l.starts_with("unplug")));
        tokio::time::sleep(Duration::from_millis(200)).await;
        let l = log.0.lock().unwrap();
        assert!(l.contains(&"unplug 0".to_string()) && l.contains(&"unplug 2".to_string()));
    }

    #[tokio::test(start_paused = true)]
    async fn reconnect_keeps_the_existing_target_while_others_play() {
        let log = Arc::new(Log::default());
        let lingering = Lingering::default();
        let bus: Arc<dyn Bus> = Arc::new(FakeBus(log.clone()));
        let device = |id| Pads::new(bus.clone(), Box::new(|_, _, _| {}))
            .for_device(id, lingering.clone());
        let mut first = device("first");
        let mut second = device("second");
        let mut third = device("third");
        first.pad(0, &st(1)).unwrap();
        second.pad(0, &st(2)).unwrap();
        third.pad(0, &st(4)).unwrap();
        first.linger(Duration::from_secs(5));
        tokio::time::sleep(Duration::from_secs(6)).await;
        let mut returned = device("first");
        let _preview = device("first");
        returned.pad(0, &st(8)).unwrap();
        first.pad(0, &st(16)).unwrap();
        first.off(0);
        assert_eq!(*log.0.lock().unwrap(), [
            "plug 0", "update 0 1", "plug 0", "update 0 2", "plug 0", "update 0 4",
            "update 0 0", "update 0 0", "update 0 8",
        ]);

        returned.linger(Duration::from_secs(5));
        second.linger(Duration::from_secs(5));
        third.linger(Duration::from_secs(5));
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert_eq!(log.0.lock().unwrap().iter().filter(|l| *l == "unplug 0").count(), 3);
    }

    #[test]
    fn three_devices_have_independent_controller_zero_and_disconnect_is_local() {
        struct MultiBus(Arc<Mutex<Vec<Option<PadState>>>>);
        struct MultiTarget { index: usize, states: Arc<Mutex<Vec<Option<PadState>>>> }
        impl Bus for MultiBus {
            fn plug(&self, _id: u8, _rumble: Rumble) -> Option<Box<dyn Target>> {
                let index = { let mut states=self.0.lock().unwrap(); let i=states.len();states.push(Some(st(0)));i };
                Some(Box::new(MultiTarget {index,states:self.0.clone()}))
            }
        }
        impl Target for MultiTarget {
            fn update(&mut self, state: &PadState) -> bool {self.states.lock().unwrap()[self.index]=Some(*state);true}
        }
        impl Drop for MultiTarget {fn drop(&mut self){self.states.lock().unwrap()[self.index]=None;}}
        let states=Arc::new(Mutex::new(Vec::new()));
        let bus:Arc<dyn Bus>=Arc::new(MultiBus(states.clone()));
        let lingering=Lingering::default();
        let mut devices:Vec<_>=(0..3).map(|n|Pads::new(bus.clone(),Box::new(|_,_,_|{}))
            .for_device(&format!("device-{n}"),lingering.clone())).collect();
        for (n,device) in devices.iter_mut().enumerate(){device.pad(0,&st(1<<n)).unwrap();}
        assert_eq!(*states.lock().unwrap(),vec![Some(st(1)),Some(st(2)),Some(st(4))]);
        devices[0].off(0);
        assert_eq!(*states.lock().unwrap(),vec![None,Some(st(2)),Some(st(4))]);
    }

    #[test]
    fn status_text_names_the_missing_driver() {
        assert_eq!(status_for(true), (true, "Gamepad ready"));
        let (ok, text) = status_for(false);
        assert!(!ok && text.contains("ViGEmBus"));
        assert_eq!(status().0, ViGEm::connect().is_some());
    }

    #[test]
    fn real_vigem_plug_update_unplug() {
        let Some(bus) = ViGEm::connect() else {
            eprintln!("ViGEmBus not installed: skipped");
            return;
        };
        let mut t = bus.plug(0, Box::new(|_, _| {})).expect("plug");
        for i in 0..50 {
            assert!(t.update(&st(i)));
        }
        drop(t);
    }
}
