//! Virtual Xbox 360 style controllers, one per phone pad id. The platform supplies the `Bus`
//! (VIIPER on Windows, uinput on Linux); everything else is shared.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type RumbleRoute = dyn Fn(u8, u8, u8) + Send + Sync;

/// Keeps each device's virtual controllers in one place across authenticated connections.
#[derive(Clone, Default)]
pub struct Lingering(Arc<Mutex<HashMap<String, Arc<Mutex<DevicePads>>>>>);

#[derive(Default)]
struct DevicePads {
    generation: u64,
    parked_until: Option<tokio::time::Instant>,
    route: Arc<Mutex<Option<Arc<RumbleRoute>>>>,
    targets: [Option<Box<dyn Target>>; MAX_CONTROLLERS],
}

impl Lingering {
    fn prune(&self) {
        let mut devices = self.0.lock().unwrap();
        let playing = devices.values().any(|pads| {
            let pads = pads.lock().unwrap();
            pads.parked_until.is_none() && pads.targets.iter().any(Option::is_some)
        });
        let now = tokio::time::Instant::now();
        devices.retain(|_, pads| {
            let pads = pads.lock().unwrap();
            pads.parked_until.is_none_or(|until| until > now)
                || (playing && pads.targets.iter().any(Option::is_some))
        });
    }
}

/// XInput state from a `pad` message.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PadState {
    pub btn: u16,
    pub lt: u8,
    pub rt: u8,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
}

/// Rumble from a game: (lo = large motor, hi = small motor).
pub type Rumble = Box<dyn Fn(u8, u8) + Send>;

/// What a virtual controller appears as on the host. Clients choose; the host offers the kinds
/// its bus supports as `pad.<name>` capabilities (Xbox 360 is always there as `pad`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum PadKind {
    #[default]
    #[serde(rename = "x360")]
    X360,
    #[serde(rename = "ds4")]
    Ds4,
    #[serde(rename = "dualsense")]
    DualSense,
    #[serde(rename = "ns2pro")]
    Ns2Pro,
}

impl PadKind {
    pub const ALL: [PadKind; 4] = [PadKind::X360, PadKind::Ds4, PadKind::DualSense, PadKind::Ns2Pro];
    pub fn name(self) -> &'static str {
        match self {
            PadKind::X360 => "x360",
            PadKind::Ds4 => "ds4",
            PadKind::DualSense => "dualsense",
            PadKind::Ns2Pro => "ns2pro",
        }
    }
}

/// The controller bus; `plug` creates a controller that is unplugged when dropped.
pub trait Bus: Send + Sync {
    fn plug(&self, id: u8, rumble: Rumble) -> Option<Box<dyn Target>>;
    /// Kinds besides Xbox 360 this bus can create.
    fn kinds(&self) -> &[PadKind] {
        &[]
    }
    fn plug_kind(&self, id: u8, kind: PadKind, rumble: Rumble) -> Option<Box<dyn Target>> {
        let _ = kind;
        self.plug(id, rumble)
    }
}

pub trait Target: Send {
    fn update(&mut self, s: &PadState) -> bool;
}

/// Games read at most four XInput controllers. This is the one count for the whole PC, so a
/// friend cannot push the owner's controller out, and friends cannot fill every slot.
pub const MAX_CONTROLLERS: usize = 4;
/// Most controllers all friends together may use. One slot stays for the owner.
pub const MAX_FRIEND_CONTROLLERS: usize = 3;
/// Most controllers one friend may use.
pub const MAX_PER_FRIEND: usize = 2;

#[derive(Default)]
pub struct Budget {
    total: std::sync::atomic::AtomicUsize,
    friends: std::sync::atomic::AtomicUsize,
}

/// Who a session's controllers count against.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Who {
    Owner,
    Friend,
}

struct Permit(Arc<Budget>, Who);
impl Drop for Permit {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering::SeqCst;
        self.0.total.fetch_sub(1, SeqCst);
        if self.1 == Who::Friend {
            self.0.friends.fetch_sub(1, SeqCst);
        }
    }
}
impl Budget {
    /// A slot, or None when the PC is out of controllers for this kind of session.
    fn take(self: &Arc<Self>, who: Who) -> Option<Permit> {
        use std::sync::atomic::Ordering::SeqCst;
        let mut total = self.total.load(SeqCst);
        loop {
            if total >= MAX_CONTROLLERS {
                return None;
            }
            match self.total.compare_exchange(total, total + 1, SeqCst, SeqCst) {
                Ok(_) => break,
                Err(now) => total = now,
            }
        }
        if who == Who::Friend && self.friends.fetch_add(1, SeqCst) >= MAX_FRIEND_CONTROLLERS {
            self.friends.fetch_sub(1, SeqCst);
            self.total.fetch_sub(1, SeqCst);
            return None;
        }
        Some(Permit(self.clone(), who))
    }
    pub fn in_use(&self) -> usize {
        self.total.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// A plugged controller that gives its slot back when it goes away, lingering or not.
struct Counted(Box<dyn Target>, Permit);
impl Target for Counted {
    fn update(&mut self, s: &PadState) -> bool {
        self.0.update(s)
    }
}

/// One session's controllers, ids 0..=3.
pub struct Pads {
    bus: Arc<dyn Bus>,
    on_rumble: Arc<RumbleRoute>,
    local: Mutex<DevicePads>,
    device: Option<(String, Lingering, u64)>,
    budget: Option<(Arc<Budget>, Who, usize)>,
    ended: bool,
    kind: PadKind,
}

impl Pads {
    pub fn new(bus: Arc<dyn Bus>, on_rumble: Box<dyn Fn(u8, u8, u8) + Send + Sync>) -> Self {
        Pads { bus, on_rumble: on_rumble.into(), local: Mutex::default(), device: None, budget: None, ended: false, kind: PadKind::X360 }
    }

    /// Counts this session against the PC's controller budget; `each` caps this session alone.
    pub fn with_budget(mut self, budget: Arc<Budget>, who: Who, each: usize) -> Self {
        self.budget = Some((budget, who, each));
        self
    }

    /// Opening a preview or file connection must not claim another session's controllers.
    pub fn for_device(mut self, device: &str, lingering: Lingering) -> Self {
        static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let generation = GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.device = Some((device.to_string(), lingering, generation));
        self
    }

    fn with_pads<T>(&self, create: bool, f: impl FnOnce(&mut DevicePads, u64) -> T) -> Option<T> {
        let Some((device, lingering, generation)) = &self.device else {
            return Some(f(&mut self.local.lock().unwrap(), 0));
        };
        let mut registry = lingering.0.lock().unwrap();
        let pads = if create {
            registry.entry(device.clone()).or_default().clone()
        } else {
            registry.get(device)?.clone()
        };
        let mut pads = pads.lock().unwrap();
        drop(registry);
        Some(f(&mut pads, *generation))
    }

    /// The kind for controllers this session plugs from now on. Controllers already plugged,
    /// including ones kept from an earlier connection, keep theirs.
    pub fn set_kind(&mut self, kind: PadKind) {
        self.kind = if kind == PadKind::X360 || self.bus.kinds().contains(&kind) { kind } else { PadKind::X360 };
    }

    /// Creates the controller on first use, then updates it.
    pub fn pad(&mut self, id: u8, s: &PadState) -> Result<(), &'static str> {
        if id as usize >= MAX_CONTROLLERS { return Err("bad_request"); }
        if self.ended { return Ok(()); }
        self.with_pads(true, |pads, generation| {
            if generation < pads.generation || (generation == pads.generation && pads.parked_until.is_some()) {
                return Ok(());
            }
            let plugged = pads.targets.iter().flatten().count();
            if generation > pads.generation {
                for target in pads.targets.iter_mut().flatten() { target.update(&PadState::default()); }
            }
            pads.generation = generation;
            pads.parked_until = None;
            *pads.route.lock().unwrap() = Some(self.on_rumble.clone());
            let slot = &mut pads.targets[id as usize];
            if slot.is_none() {
                let route = pads.route.clone();
                let permit = match &self.budget {
                    Some((budget, who, each)) => {
                        if plugged >= *each {
                            return Err("pad_limit");
                        }
                        Some(budget.take(*who).ok_or("pad_limit")?)
                    }
                    None => None,
                };
                let target = self.bus.plug_kind(id, self.kind, Box::new(move |lo, hi| {
                    let callback = route.lock().unwrap().clone();
                    if let Some(callback) = callback { callback(id, lo, hi); }
                })).ok_or("internal")?;
                *slot = Some(match permit {
                    Some(permit) => Box::new(Counted(target, permit)),
                    None => target,
                });
            }
            if slot.as_mut().is_some_and(|t| t.update(s)) {
                Ok(())
            } else {
                *slot = None;
                Err("internal")
            }
        }).expect("created when needed")
    }

    pub fn off(&mut self, id: u8) {
        self.with_pads(false, |pads, generation| {
            if generation == pads.generation && pads.parked_until.is_none() {
                if let Some(slot) = pads.targets.get_mut(id as usize) { *slot = None; }
            }
        });
        if let Some((_, lingering, _)) = &self.device {
            lingering.prune();
        }
    }

    /// Lets go of every stick and button. The controllers stay plugged in and carry on when they are
    /// used again.
    pub fn rest(&mut self) {
        self.with_pads(false, |pads, generation| {
            if generation == pads.generation && pads.parked_until.is_none() {
                for target in pads.targets.iter_mut().flatten() { target.update(&PadState::default()); }
            }
        });
    }

    /// Keeps disconnected controllers neutral and plugged while other players are still present.
    /// After the last player leaves, `d` is the minimum reconnect grace period.
    pub fn linger(&mut self, d: Duration) {
        self.ended = true;
        let runtime = tokio::runtime::Handle::try_current().ok();
        let until = tokio::time::Instant::now() + d;
        let parked = self.with_pads(false, |pads, generation| {
            if generation != pads.generation || pads.parked_until.is_some() { return false; }
            if self.device.is_none() && pads.targets.iter().all(Option::is_none) { return false; }
            *pads.route.lock().unwrap() = None;
            for target in pads.targets.iter_mut().flatten() { target.update(&PadState::default()); }
            pads.parked_until = Some(if runtime.is_some() { until } else { tokio::time::Instant::now() });
            true
        }).unwrap_or(false);
        if !parked { return; }
        if let Some((_, lingering, _)) = &self.device {
            let lingering = lingering.clone();
            if let Some(runtime) = runtime {
                runtime.spawn(async move { tokio::time::sleep_until(until).await; lingering.prune(); });
            } else {
                lingering.prune();
            }
        } else {
            let targets = std::mem::take(&mut self.local.get_mut().unwrap().targets);
            if let Some(runtime) = runtime {
                runtime.spawn(async move { tokio::time::sleep_until(until).await; drop(targets); });
            }
        }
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
    fn friends_get_two_each_three_together_and_the_owner_keeps_one() {
        let log = Arc::new(Log::default());
        let bus: Arc<dyn Bus> = Arc::new(FakeBus(log.clone()));
        let budget = Arc::new(Budget::default());
        let new = |who, each| Pads::new(bus.clone(), Box::new(|_, _, _| {})).with_budget(budget.clone(), who, each);
        let (mut a, mut b, mut owner) = (new(Who::Friend, MAX_PER_FRIEND), new(Who::Friend, MAX_PER_FRIEND), new(Who::Owner, 4));
        assert_eq!(a.pad(0, &st(1)), Ok(()));
        assert_eq!(a.pad(1, &st(1)), Ok(()));
        assert_eq!(a.pad(2, &st(1)), Err("pad_limit"), "two per friend");
        assert_eq!(b.pad(0, &st(1)), Ok(()));
        assert_eq!(b.pad(1, &st(1)), Err("pad_limit"), "three for all friends");
        assert_eq!(owner.pad(0, &st(1)), Ok(()), "the owner still has a slot");
        assert_eq!(owner.pad(1, &st(1)), Err("pad_limit"), "four for the whole PC");
        assert_eq!(budget.in_use(), 4);
        a.off(0);
        assert_eq!(budget.in_use(), 3);
        assert_eq!(b.pad(1, &st(1)), Ok(()), "a freed slot is reusable");
        drop((a, b, owner));
        assert_eq!(budget.in_use(), 0, "dropping a session gives everything back");
    }

    #[tokio::test(start_paused = true)]
    async fn a_lingering_controller_keeps_its_slot_until_it_is_removed() {
        let log = Arc::new(Log::default());
        let bus: Arc<dyn Bus> = Arc::new(FakeBus(log.clone()));
        let budget = Arc::new(Budget::default());
        let mut p = Pads::new(bus, Box::new(|_, _, _| {})).with_budget(budget.clone(), Who::Friend, 2);
        p.pad(0, &st(1)).unwrap();
        p.linger(Duration::from_secs(5));
        assert_eq!(budget.in_use(), 1);
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert_eq!(budget.in_use(), 0);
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
}
