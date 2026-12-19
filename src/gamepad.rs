//! Gamepad and controller UI navigation.
//!
//! Feed controller buttons from any host with [`Ui::gamepad_button`], or call
//! [`Ui::poll_gamepad`] to read connected XInput controllers on Windows with zero static
//! dependencies. Unused, none of this is compiled in.
use crate::event::{Event, Key, Mods};
use crate::ui::Ui;
use std::time::Duration;

/// Logical controller buttons mapped onto UI focus and activation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum GamepadButton {
    /// D-pad or left stick up.
    Up,
    /// D-pad or left stick down.
    Down,
    /// D-pad or left stick left.
    Left,
    /// D-pad or left stick right.
    Right,
    /// Confirm / activate (A on Xbox, Cross on PlayStation).
    South,
    /// Back / cancel (B on Xbox, Circle on PlayStation).
    East,
    /// Secondary action (X on Xbox, Square on PlayStation).
    West,
    /// Tertiary action (Y on Xbox, Triangle on PlayStation).
    North,
    /// Previous focus group / shift-tab (LB / L1).
    LeftShoulder,
    /// Next focus group / tab (RB / R1).
    RightShoulder,
    /// Menu / Enter (Start / Options).
    Start,
    /// View / Back (Select / Share).
    Back,
}

#[derive(Default)]
struct GamepadState {
    held: u16,
    repeat_dir: Option<GamepadButton>,
    repeat_at: Duration,
    next_probe: Duration,
    slot: Option<u32>,
}

impl Ui {
    /// Routes a controller button press into focus navigation and widget activation:
    /// D-pad/stick move spatial focus (and step sliders/menus), `South` activates the focused
    /// control, `East` cancels/closes popups, and `LeftShoulder`/`RightShoulder` move Tab focus.
    pub fn gamepad_button(&mut self, button: GamepadButton) {
        let (key, mods) = match button {
            GamepadButton::Up => (Key::Up, Mods::NONE),
            GamepadButton::Down => (Key::Down, Mods::NONE),
            GamepadButton::Left => (Key::Left, Mods::NONE),
            GamepadButton::Right => (Key::Right, Mods::NONE),
            GamepadButton::South => (Key::Space, Mods::NONE),
            GamepadButton::East | GamepadButton::Back => (Key::Escape, Mods::NONE),
            GamepadButton::Start => (Key::Enter, Mods::NONE),
            GamepadButton::RightShoulder => (Key::Tab, Mods::NONE),
            GamepadButton::LeftShoulder => (Key::Tab, Mods::SHIFT),
            GamepadButton::West | GamepadButton::North => return,
        };
        if self.event(Event::Key(key, mods)) {
            self.again = true;
        }
    }

    /// Polls connected game controllers (Windows XInput loaded dynamically at runtime; graceful
    /// no-op elsewhere) and routes pressed buttons into [`gamepad_button`](Self::gamepad_button).
    ///
    /// Disconnected slots are probed on a slow cadence (every 2 s) so Windows HID enumeration
    /// never stalls high-FPS frames when no controller is attached.
    pub fn poll_gamepad(&mut self) {
        let now = self.now;
        let any = self.gamepad_state.get_or_insert_with(|| Box::new(GamepadState::default()));
        let Some(state) = any.downcast_mut::<GamepadState>() else { return };
        if now < state.next_probe {
            return;
        }
        let sample = poll_native(state.slot);
        let Some((slot, mask)) = sample else {
            (state.held, state.repeat_dir, state.slot) = (0, None, None);
            state.next_probe = now + Duration::from_secs(2);
            return;
        };
        state.slot = Some(slot);
        state.next_probe = now + Duration::from_millis(16);
        let pressed = mask & !state.held;
        state.held = mask;
        let (mut fire, mut count) = ([GamepadButton::Up; 13], 0usize);
        for (bit, btn) in BUTTON_MAP {
            if pressed & bit != 0 {
                fire[count] = btn;
                count += 1;
            }
        }
        let held_dir = DIR_MAP.iter().find_map(|&(bit, btn)| (mask & bit != 0).then_some(btn));
        match (held_dir, state.repeat_dir) {
            (Some(dir), Some(was)) if dir == was && now >= state.repeat_at => {
                fire[count] = dir;
                count += 1;
                state.repeat_at = now + Duration::from_millis(110);
            }
            (Some(dir), was) if was != Some(dir) => {
                state.repeat_dir = Some(dir);
                state.repeat_at = now + Duration::from_millis(320);
            }
            (None, _) => state.repeat_dir = None,
            _ => {}
        }
        for &btn in &fire[..count] {
            self.gamepad_button(btn);
        }
        self.wake_after(Duration::from_millis(16));
    }
}

const BIT_UP: u16 = 1 << 0;
const BIT_DOWN: u16 = 1 << 1;
const BIT_LEFT: u16 = 1 << 2;
const BIT_RIGHT: u16 = 1 << 3;
const BIT_START: u16 = 1 << 4;
const BIT_BACK: u16 = 1 << 5;
const BIT_LB: u16 = 1 << 8;
const BIT_RB: u16 = 1 << 9;
const BIT_A: u16 = 1 << 12;
const BIT_B: u16 = 1 << 13;
const BIT_X: u16 = 1 << 14;
const BIT_Y: u16 = 1 << 15;

const BUTTON_MAP: [(u16, GamepadButton); 12] = [
    (BIT_UP, GamepadButton::Up),
    (BIT_DOWN, GamepadButton::Down),
    (BIT_LEFT, GamepadButton::Left),
    (BIT_RIGHT, GamepadButton::Right),
    (BIT_A, GamepadButton::South),
    (BIT_B, GamepadButton::East),
    (BIT_X, GamepadButton::West),
    (BIT_Y, GamepadButton::North),
    (BIT_LB, GamepadButton::LeftShoulder),
    (BIT_RB, GamepadButton::RightShoulder),
    (BIT_START, GamepadButton::Start),
    (BIT_BACK, GamepadButton::Back),
];

const DIR_MAP: [(u16, GamepadButton); 4] = [(BIT_UP, GamepadButton::Up), (BIT_DOWN, GamepadButton::Down), (BIT_LEFT, GamepadButton::Left), (BIT_RIGHT, GamepadButton::Right)];

#[cfg(windows)]
fn load_xinput() -> Option<unsafe extern "system" fn(u32, *mut u8) -> u32> {
    unsafe extern "system" {
        fn LoadLibraryA(name: *const u8) -> isize;
        fn GetProcAddress(library: isize, name: *const u8) -> usize;
    }
    for dll in [c"xinput1_4.dll", c"xinput9_1_0.dll"] {
        let lib = unsafe { LoadLibraryA(dll.as_ptr().cast()) };
        let sym = if lib != 0 { unsafe { GetProcAddress(lib, c"XInputGetState".as_ptr().cast()) } } else { 0 };
        if sym != 0 {
            return Some(unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(u32, *mut u8) -> u32>(sym) });
        }
    }
    None
}

#[cfg(windows)]
fn poll_native(active: Option<u32>) -> Option<(u32, u16)> {
    use std::sync::OnceLock;

    #[repr(C)]
    #[derive(Default)]
    struct XInputGamepad {
        buttons: u16,
        left_trigger: u8,
        right_trigger: u8,
        thumb_lx: i16,
        thumb_ly: i16,
        thumb_rx: i16,
        thumb_ry: i16,
    }
    #[repr(C)]
    #[derive(Default)]
    struct XInputState {
        packet: u32,
        gamepad: XInputGamepad,
    }

    static FN: OnceLock<Option<unsafe extern "system" fn(u32, *mut u8) -> u32>> = OnceLock::new();
    let get_state = (*FN.get_or_init(load_xinput))?;

    const DEADZONE: i16 = 9_000;
    let range = active.map_or(0..4u32, |s| s..s + 1);
    for pad in range {
        let mut state = XInputState::default();
        if unsafe { get_state(pad, (&raw mut state).cast()) } == 0 {
            let mut mask = state.gamepad.buttons;
            mask |= if state.gamepad.thumb_lx < -DEADZONE {
                BIT_LEFT
            } else if state.gamepad.thumb_lx > DEADZONE {
                BIT_RIGHT
            } else {
                0
            };
            mask |= if state.gamepad.thumb_ly > DEADZONE {
                BIT_UP
            } else if state.gamepad.thumb_ly < -DEADZONE {
                BIT_DOWN
            } else {
                0
            };
            return Some((pad, mask));
        }
    }
    None
}

#[cfg(not(windows))]
fn poll_native(_active: Option<u32>) -> Option<(u32, u16)> {
    None
}

#[cfg(test)]
mod tests {
    use super::GamepadButton;
    use crate::testing::Trial;

    #[test]
    fn gamepad_navigates_focus_and_activates_buttons() {
        let mut trial = Trial::new([0u32; 2], |hits, ui| {
            ui.row().pad(16.0).gap(12.0).with(|ui| {
                hits[0] += ui.button("First").clicked as u32;
                hits[1] += ui.button("Second").clicked as u32;
            });
        });
        trial.ui.gamepad_button(GamepadButton::RightShoulder);
        trial.run();
        trial.ui.gamepad_button(GamepadButton::South);
        trial.run();
        assert_eq!(trial.app, [1, 0]);

        trial.ui.gamepad_button(GamepadButton::RightShoulder);
        trial.run();
        trial.ui.gamepad_button(GamepadButton::South);
        trial.run();
        assert_eq!(trial.app, [1, 1]);
    }
}
