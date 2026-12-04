//! The Windows client reads SDL's mapped gamepads on the controller worker thread.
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
}
