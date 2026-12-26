//! The Windows and macOS clients read SDL's mapped gamepads on the controller worker thread.
use super::{logic::*, Source};
use sdl3_sys::{
    gamepad::*,
    hints::*,
    init::*,
    joystick::{SDL_JoystickID, SDL_SetJoystickEventsEnabled},
    stdinc::SDL_free,
};
use std::{
    collections::BTreeMap,
    ptr::NonNull,
    time::{Duration, Instant},
};

/// Starting and stopping parts of SDL is not safe between threads: the gamepad worker, the camera and
/// Settings' camera list each do it on their own.
pub(crate) fn turn() -> std::sync::MutexGuard<'static, ()> {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

struct Gamepad(NonNull<SDL_Gamepad>);

impl Drop for Gamepad {
    fn drop(&mut self) {
        // SAFETY: this handle owns a successful SDL_OpenGamepad call.
        unsafe { SDL_CloseGamepad(self.0.as_ptr()) };
    }
}

impl Gamepad {
    fn state(&self) -> State {
        let pad = self.0.as_ptr();
        // SAFETY: the handle is live and belongs to this thread.
        unsafe {
            let mut btn = 0;
            for (button, bit) in [
                (SDL_GAMEPAD_BUTTON_SOUTH, A),
                (SDL_GAMEPAD_BUTTON_EAST, B),
                (SDL_GAMEPAD_BUTTON_WEST, X),
                (SDL_GAMEPAD_BUTTON_NORTH, Y),
                (SDL_GAMEPAD_BUTTON_BACK, BACK),
                (SDL_GAMEPAD_BUTTON_GUIDE, GUIDE),
                (SDL_GAMEPAD_BUTTON_START, START),
                (SDL_GAMEPAD_BUTTON_LEFT_STICK, LS),
                (SDL_GAMEPAD_BUTTON_RIGHT_STICK, RS),
                (SDL_GAMEPAD_BUTTON_LEFT_SHOULDER, LB),
                (SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER, RB),
                (SDL_GAMEPAD_BUTTON_DPAD_UP, DPAD_UP),
                (SDL_GAMEPAD_BUTTON_DPAD_DOWN, DPAD_DOWN),
                (SDL_GAMEPAD_BUTTON_DPAD_LEFT, DPAD_LEFT),
                (SDL_GAMEPAD_BUTTON_DPAD_RIGHT, DPAD_RIGHT),
            ] {
                if SDL_GetGamepadButton(pad, button) {
                    btn |= bit;
                }
            }
            let read = |axis| SDL_GetGamepadAxis(pad, axis);
            let (lx, ly) = stick(
                read(SDL_GAMEPAD_AXIS_LEFTX),
                flip(read(SDL_GAMEPAD_AXIS_LEFTY)),
                1200,
            );
            let (rx, ry) = stick(
                read(SDL_GAMEPAD_AXIS_RIGHTX),
                flip(read(SDL_GAMEPAD_AXIS_RIGHTY)),
                1200,
            );
            State {
                btn,
                lx,
                ly,
                rx,
                ry,
                lt: trigger(
                    read(SDL_GAMEPAD_AXIS_LEFT_TRIGGER) as i32,
                    0,
                    i16::MAX as i32,
                ),
                rt: trigger(
                    read(SDL_GAMEPAD_AXIS_RIGHT_TRIGGER) as i32,
                    0,
                    i16::MAX as i32,
                ),
            }
        }
    }

    fn rumble(&self, lo: u8, hi: u8) {
        let (left, right) = rumble16(lo, hi);
        // SAFETY: the handle stays open. Focus loss and worker teardown stop the effect.
        unsafe { SDL_RumbleGamepad(self.0.as_ptr(), left, right, u32::MAX) };
    }
}

pub struct Sdl {
    pads: BTreeMap<u64, Gamepad>,
    next_scan: Instant,
}

impl Sdl {
    pub fn open() -> Option<Self> {
        let _turn = turn();
        // SAFETY: this worker owns the SDL gamepad subsystem. Secpar forwards neutral state without focus.
        unsafe {
            SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, c"1".as_ptr());
            SDL_SetHint(SDL_HINT_JOYSTICK_HIDAPI_WII, c"1".as_ptr());
            if !SDL_InitSubSystem(SDL_INIT_GAMEPAD) {
                return None;
            }
            SDL_SetGamepadEventsEnabled(false);
            SDL_SetJoystickEventsEnabled(false);
        }
        secpar_client::connlog::note("gamepad", "client", "SDL controller capture ready", 0);
        Some(Self {
            pads: BTreeMap::new(),
            next_scan: Instant::now(),
        })
    }

    fn scan(&mut self) {
        let mut count = 0;
        // SAFETY: SDL returns an owned allocation of count IDs on success. We free it once below.
        unsafe {
            let ids = SDL_GetGamepads(&mut count);
            if ids.is_null() {
                return;
            }
            for &SDL_JoystickID(id) in std::slice::from_raw_parts(ids, count as usize) {
                if self.pads.len() == MAX_PADS {
                    break;
                }
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    self.pads.entry(u64::from(id))
                {
                    if let Some(pad) = NonNull::new(SDL_OpenGamepad(SDL_JoystickID(id))) {
                        entry.insert(Gamepad(pad));
                    }
                }
            }
            SDL_free(ids.cast());
        }
    }
}

impl Source for Sdl {
    fn poll(&mut self) -> Vec<(u64, State)> {
        // SAFETY: gamepad subsystem is initialized and every retained handle is live.
        unsafe {
            SDL_UpdateGamepads();
            self.pads
                .retain(|_, pad| SDL_GamepadConnected(pad.0.as_ptr()));
        }
        let now = Instant::now();
        if now >= self.next_scan {
            self.next_scan = now + Duration::from_millis(250);
            self.scan();
        }
        self.pads
            .iter()
            .map(|(&key, pad)| (key, pad.state()))
            .collect()
    }

    fn rumble(&mut self, key: u64, lo: u8, hi: u8) {
        if let Some(pad) = self.pads.get(&key) {
            pad.rumble(lo, hi);
        }
    }

    fn silence(&mut self) {
        for pad in self.pads.values() {
            pad.rumble(0, 0);
        }
    }
}

impl Drop for Sdl {
    fn drop(&mut self) {
        let _turn = turn();
        self.pads.clear();
        // SAFETY: balances initialization on the same worker.
        unsafe { SDL_QuitSubSystem(SDL_INIT_GAMEPAD) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdl3_sys::joystick::{
        SDL_AttachVirtualJoystick, SDL_DetachVirtualJoystick, SDL_SetJoystickVirtualAxis,
        SDL_SetJoystickVirtualButton, SDL_VirtualJoystickDesc, SDL_JOYSTICK_TYPE_GAMEPAD,
    };

    #[test]
    fn maps_a_virtual_gamepad_and_releases_it_when_removed() {
        let mut source = Sdl::open().expect("SDL gamepad subsystem");
        let desc = SDL_VirtualJoystickDesc {
            version: std::mem::size_of::<SDL_VirtualJoystickDesc>() as u32,
            r#type: SDL_JOYSTICK_TYPE_GAMEPAD.0 as u16,
            naxes: SDL_GAMEPAD_AXIS_COUNT.0 as u16,
            nbuttons: SDL_GAMEPAD_BUTTON_COUNT.0 as u16,
            ..Default::default()
        };
        // SAFETY: the descriptor and opened gamepad are live throughout these calls.
        unsafe {
            let id = SDL_AttachVirtualJoystick(&desc);
            assert_ne!(id.0, 0);
            let gamepad = Gamepad(NonNull::new(SDL_OpenGamepad(id)).expect("open virtual gamepad"));
            let joystick = SDL_GetGamepadJoystick(gamepad.0.as_ptr());
            assert!(SDL_SetJoystickVirtualButton(
                joystick,
                SDL_GAMEPAD_BUTTON_SOUTH.0,
                true
            ));
            assert!(SDL_SetJoystickVirtualAxis(
                joystick,
                SDL_GAMEPAD_AXIS_LEFTY.0,
                i16::MIN
            ));
            let key = u64::from(id.0);
            source.pads.insert(key, gamepad);
            let (_, state) = source
                .poll()
                .into_iter()
                .find(|(id, _)| *id == key)
                .unwrap();
            assert_eq!(state.btn, A);
            assert_eq!(state.ly, i16::MAX);
            assert!(SDL_DetachVirtualJoystick(id));
            assert!(source.poll().iter().all(|(id, _)| *id != key));
        }
    }

    /// Every controller type a Windows host creates, read back through SDL as a game would: A held,
    /// left stick right and up, left trigger half way. Needs libVIIPER.dll beside the test and the
    /// usbip-win2 driver: `cargo test --lib host_controller_kinds -- --ignored`.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn host_controller_kinds_read_back_as_sent() {
        use pc_remote_host::pad::{Bus, PadKind, PadState, Viiper};
        let bus = Viiper::connect().expect("VIIPER and its driver");
        let mut source = Sdl::open().expect("SDL gamepad subsystem");
        let before: Vec<u64> = source.poll().into_iter().map(|(k, _)| k).collect();
        let sent = PadState { btn: A, lt: 128, rt: 0, lx: 30000, ly: 30000, rx: 0, ry: 0 };
        let kinds = [PadKind::X360, PadKind::Ds4, PadKind::DualSense];
        for kind in kinds {
            let mut pad = bus.plug_kind(0, kind, Box::new(|_, _| {})).expect("plug");
            let end = std::time::Instant::now() + std::time::Duration::from_secs(8);
            let mut seen = None;
            while std::time::Instant::now() < end && seen.is_none() {
                assert!(pad.update(&sent));
                let all = source.poll();
                seen = all.into_iter().find(|(k, s)| !before.contains(k) && s.btn & A != 0);
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            let (key, _) = seen.unwrap_or_else(|| panic!("{kind:?}: SDL saw no new pad with A held"));
            // Read again once the device has settled.
            std::thread::sleep(std::time::Duration::from_millis(300));
            assert!(pad.update(&sent));
            std::thread::sleep(std::time::Duration::from_millis(100));
            let (_, s) = source.poll().into_iter().find(|(k, _)| *k == key).expect("still there");
            eprintln!("{kind:?}: btn {:#06x} lt {} lx {} ly {}", s.btn, s.lt, s.lx, s.ly);
            assert!(s.lx > 20000 && s.ly > 20000, "{kind:?}: stick right and up, got {} {}", s.lx, s.ly);
            assert!(s.lt > 100, "{kind:?}: analog trigger");
            drop(pad);
            std::thread::sleep(std::time::Duration::from_millis(800));
        }
    }
}
