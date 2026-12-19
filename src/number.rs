//! Number boxes: a box that shows a number, takes a new one from the keyboard, and steps by
//! keys and the wheel; with optional bounds and a unit.
//!
//! ```ignore
//! ui.number(&mut app.copies, 1);
//! ui.number_in(&mut app.weight, 0.0..=500.0, 0.5, "kg");
//! ```
//!
//! What is typed becomes the number as soon as it parses. Text that can never become a number,
//! or is out of bounds, is refused: the number stays, a note under the box says why while it is
//! typed into (screen readers hear it too), and when focus leaves, the box shows the number
//! again. Text that may still become one ("-", "1.") is waited for silently. The number is
//! written with the person's digits and decimal mark ([`ui.locale`](Ui::locale)) and read back
//! with them, or with 0–9 and a point.
use crate::accessibility::Role;
use crate::color::Color;
use crate::event::{Key, Mods};
use crate::id::Id;
use crate::layout::{Align, Flow, Length};
use crate::locale::Locale;
use crate::text_edit::Kind;
use crate::ui::{Anchor, Response, Ui};
use std::fmt::{Arguments, Display, Write};
use std::ops::RangeInclusive;
use std::str::FromStr;

/// The layer under a number box that says why the text is refused.
const REFUSED: Id = 0x5e5e_0d0d_5e5e_0d0d;
/// A number box's greatest width.
const WIDEST: f32 = 120.0;

/// The number types a `number` box or a `drag` can hold: every Rust number type.
pub trait Number: Copy + PartialEq + Display + FromStr {
    /// The number as an `f64`, to compute with.
    fn to_f64(self) -> f64;
    /// The nearest number of this type.
    fn from_f64(value: f64) -> Self;
}

/// The integer types a hexadecimal number box ([`Ui::hex`], [`Ui::hex_in`], [`Ui::hex_with`]) can
/// hold: every Rust integer type up to 64 bits, converted losslessly through `i128`.
pub trait HexNumber: Number {
    /// Smallest representable value of this type as `i128`.
    const MIN_I128: i128;
    /// Largest representable value of this type as `i128`.
    const MAX_I128: i128;
    /// Number of hexadecimal digits in the full bit width of this type.
    const HEX_DIGITS: usize;
    /// Lossless conversion to `i128`.
    fn to_i128(self) -> i128;
    /// Converts from `i128`, clamping to `[Self::MIN_I128, Self::MAX_I128]`.
    fn from_i128(value: i128) -> Self;
}

/// How a hexadecimal number box formats its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HexFormat {
    /// Whether to show the `0x` prefix (`0xFF` vs `FF`).
    pub prefix: bool,
    /// Whether hex digits `A`–`F` are uppercase (`0xFF` vs `0xff`).
    pub uppercase: bool,
    /// Minimum number of hex digits, zero-padded on the left (`0` for no padding).
    pub width: usize,
}

impl Default for HexFormat {
    fn default() -> Self {
        Self::UPPER
    }
}

impl HexFormat {
    /// Uppercase hexadecimal with `0x` prefix and no zero-padding (`0xFF`).
    pub const UPPER: Self = Self { prefix: true, uppercase: true, width: 0 };
    /// Lowercase hexadecimal with `0x` prefix and no zero-padding (`0xff`).
    pub const LOWER: Self = Self { prefix: true, uppercase: false, width: 0 };
    /// Zero-pads formatted hex digits to at least `width` characters.
    pub const fn width(self, width: usize) -> Self {
        Self { width, ..self }
    }
    /// Uses lowercase hex digits (`a`–`f`).
    pub const fn lowercase(self) -> Self {
        Self { uppercase: false, ..self }
    }
    /// Omits the leading `0x` prefix.
    pub const fn no_prefix(self) -> Self {
        Self { prefix: false, ..self }
    }
    /// Formats `value` in hexadecimal according to this format, handling `i64::MIN` safely.
    fn format_i128(self, value: i128) -> String {
        let mut out = String::new();
        if value < 0 {
            out.push('-');
        }
        if self.prefix {
            out.push_str("0x");
        }
        let mag = value.unsigned_abs();
        let w = self.width;
        let _ = if self.uppercase { write!(out, "{mag:0w$X}") } else { write!(out, "{mag:0w$x}") };
        out
    }
}

macro_rules! numbers {
    ($nearest:ident: $($kind:ty)*) => {$(
        impl Number for $kind {
            fn to_f64(self) -> f64 {
                self as f64
            }
            fn from_f64(value: f64) -> Self {
                $nearest(value) as $kind
            }
        }
    )*};
}
numbers!(whole: i8 i16 i32 i64 isize u8 u16 u32 u64 usize);
numbers!(as_it_is: f32 f64);

macro_rules! hex_numbers {
    ($($kind:ty)*) => {$(
        impl HexNumber for $kind {
            const MIN_I128: i128 = <$kind>::MIN as i128;
            const MAX_I128: i128 = <$kind>::MAX as i128;
            const HEX_DIGITS: usize = std::mem::size_of::<$kind>() * 2;
            fn to_i128(self) -> i128 {
                self as i128
            }
            fn from_i128(value: i128) -> Self {
                value.clamp(Self::MIN_I128, Self::MAX_I128) as $kind
            }
        }
    )*};
}
hex_numbers!(i8 i16 i32 i64 isize u8 u16 u32 u64 usize);

fn whole(value: f64) -> f64 {
    value.round()
}
fn as_it_is(value: f64) -> f64 {
    value
}

/// Where `steps` steps take a number from `from`: the first to the next whole number of steps
/// from `base`, the rest a step each; rounded to the step's decimals as `written`, so three
/// steps of 0.1 give 0.3.
fn steps_on(from: f64, written: Arguments, step: f64, base: f64, steps: f64) -> f64 {
    let step = step.abs().max(f64::MIN_POSITIVE);
    let steps_in = (from - base) / step;
    let steps_in = if (steps_in - steps_in.round()).abs() < 1e-6 { steps_in.round() } else { steps_in };
    let on = base + (if steps > 0.0 { steps_in.floor() } else { steps_in.ceil() } + steps) * step;
    let places = written.to_string().split_once('.').map_or(0, |(_, places)| places.len().min(15));
    let scale = 10f64.powi(places as i32);
    (on * scale).round() / scale
}

/// Lossless `i128` step calculation for hexadecimal number boxes.
fn steps_on_i128(from: i128, step: i128, base: i128, steps: i128) -> i128 {
    let step = step.unsigned_abs().max(1) as i128;
    let rem = from.saturating_sub(base).rem_euclid(step);
    let offset = if rem == 0 {
        steps.saturating_mul(step)
    } else if steps > 0 {
        steps.saturating_mul(step).saturating_sub(rem)
    } else {
        (steps + 1).saturating_mul(step).saturating_sub(rem)
    };
    from.saturating_add(offset)
}

/// Outcome of parsing a hexadecimal number box's current text.
enum HexParse {
    Value(i128),
    Incomplete,
    Invalid,
    TooSmall,
    TooLarge,
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Parses typed or pasted hex with optional `-`, optional `0x`/`0X`, and `_` separators.
fn parse_hex(typed: &str, signed: bool) -> HexParse {
    let s = typed.trim();
    if s.is_empty() {
        return HexParse::Incomplete;
    }
    let (neg, rest) = match s.strip_prefix('-') {
        Some(_) if !signed => return HexParse::Invalid,
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let prefixed = rest.starts_with("0x") || rest.starts_with("0X");
    let digits = if prefixed { &rest[2..] } else { rest };
    if digits.is_empty() {
        return HexParse::Incomplete;
    }
    let (mut mag, mut count, mut overflow) = (0u128, 0usize, false);
    for b in digits.bytes() {
        if b == b'_' {
            continue;
        }
        let Some(digit) = hex_digit(b) else { return HexParse::Invalid };
        count += 1;
        match mag.checked_mul(16).and_then(|v| v.checked_add(digit as u128)) {
            Some(next) => mag = next,
            None => overflow = true,
        }
    }
    if count == 0 {
        return if prefixed { HexParse::Incomplete } else { HexParse::Invalid };
    }
    if overflow {
        return if neg { HexParse::TooSmall } else { HexParse::TooLarge };
    }
    if neg {
        let min_mag = i128::MIN.unsigned_abs();
        if mag > min_mag {
            return HexParse::TooSmall;
        }
        let val = if mag == min_mag { i128::MIN } else { -(mag as i128) };
        HexParse::Value(val)
    } else if mag > i128::MAX as u128 {
        HexParse::TooLarge
    } else {
        HexParse::Value(mag as i128)
    }
}

/// Why typed text is refused: it is not a number and cannot become one; below the least; above
/// the most.
#[derive(Clone, Copy, PartialEq)]
enum Refused {
    NoNumber,
    TooSmall,
    TooLarge,
}

/// Number boxes, typed and stepped.
impl Ui {
    /// A box for a number of any type, typed like text. Up and Down step by `step` (ten steps
    /// with Shift, or Page Up and Page Down), as does the wheel over the focused box (ten steps
    /// sideways or with Shift). `changed` says when the number changed; a change automatically
    /// schedules a rerun before painting, so [`rerun`](Self::rerun) is not needed.
    pub fn number<T: Number>(&mut self, value: &mut T, step: T) -> Response {
        self.number_of(value, None, step, "")
    }
    /// The same for a number in `range`, with `unit` after it ("kg", "%"; "" for none). Steps
    /// stop at the ends; typed values beyond them are refused. Changes rerun automatically before
    /// painting (no [`rerun`](Self::rerun) needed).
    pub fn number_in<T: Number>(&mut self, value: &mut T, range: RangeInclusive<T>, step: T, unit: &str) -> Response {
        let (least, most) = range.into_inner();
        self.number_of(value, Some([least, most]), step, unit)
    }

    /// A lossless hexadecimal number box for any integer type up to 64 bits, formatted as
    /// [`HexFormat::UPPER`]. Up/Down and the wheel step by `step` (16× with Shift, Page Up/Down,
    /// or horizontal wheel). Changes rerun automatically before painting (no
    /// [`rerun`](Self::rerun) needed).
    pub fn hex<T: HexNumber>(&mut self, value: &mut T, step: T) -> Response {
        self.hex_with(value, None, step, HexFormat::UPPER)
    }
    /// The same for an integer in `range`, formatted as [`HexFormat::UPPER`]. Steps clamp to
    /// `range` and out-of-range typed values are refused with hex bounds. Changes rerun
    /// automatically before painting (no [`rerun`](Self::rerun) needed).
    pub fn hex_in<T: HexNumber>(&mut self, value: &mut T, range: RangeInclusive<T>, step: T) -> Response {
        self.hex_with(value, Some(range), step, HexFormat::UPPER)
    }
    /// A lossless hexadecimal number box with optional `range` and custom [`HexFormat`]. Uses
    /// exact `i128` arithmetic (preserving full 64-bit precision) and [`Locale::PLAIN`]
    /// formatting. Changes rerun automatically before painting (no [`rerun`](Self::rerun) needed).
    pub fn hex_with<T: HexNumber>(&mut self, value: &mut T, range: Option<RangeInclusive<T>>, step: T, format: HexFormat) -> Response {
        let was = *value;
        let type_bounds = [T::MIN_I128, T::MAX_I128];
        let bounds = range.map(|r| {
            let (lo, hi) = r.into_inner();
            [lo.to_i128(), hi.to_i128()]
        });
        let (mut state, to, refused) = self.hex_box(was.to_i128(), step.to_i128(), type_bounds, bounds, format);
        if let Some(to) = to {
            *value = T::from_i128(to);
        }
        let [least, most] = bounds.map_or(type_bounds, |[lo, hi]| [lo.max(type_bounds[0]), hi.min(type_bounds[1])]);
        self.retell_as_value(&state, Role::SpinButton, [value.to_f64(), least as f64, most as f64].map(|part| part.clamp(f32::MIN as f64, f32::MAX as f64) as f32));
        self.tell_step(step.to_f64() as f32);
        if let Some(refused) = refused {
            let beyond = match refused {
                Refused::NoNumber => String::new(),
                Refused::TooSmall => format.format_i128(least),
                Refused::TooLarge => format.format_i128(most),
            };
            self.refuse(&state, refused, &beyond, state.changed, false);
        }
        state.changed = *value != was;
        self.again |= state.changed;
        state
    }

    /// Non-generic core of [`hex_with`](Self::hex_with), operating entirely in lossless `i128`.
    fn hex_box(&mut self, value: i128, step: i128, type_bounds: [i128; 2], range: Option<[i128; 2]>, format: HexFormat) -> (Response, Option<i128>, Option<Refused>) {
        let [least, most] = range.map_or(type_bounds, |[lo, hi]| [lo.max(type_bounds[0]), hi.min(type_bounds[1])]);
        let signed = type_bounds[0] < 0;
        self.el().flow(Flow::Stack).w(Length::Grow(1.0)).max(WIDEST, f32::INFINITY).open();
        let keys = if self.focus == self.next_id() { self.hex_keys() } else { 0 };
        let formatted = format.format_i128(value);
        let state = self.entry_box(format_args!("{formatted}"), Locale::PLAIN, "");
        self.close();
        let mut to = None;
        let steps = keys + self.hex_wheel(&state);
        if steps != 0 {
            let on = steps_on_i128(value, step, range.map_or(0, |[lo, _]| lo), steps);
            (to, self.entry.0, self.again) = (Some(on.clamp(least, most)), 0, true);
        }
        if let Some((_, set)) = self.reader_sets.take_if(|(of, _)| *of == state.id) {
            (to, self.entry.0) = (Some((set.round() as i128).clamp(least, most)), 0);
        }
        if !(state.focused && self.entry.0 == state.id) {
            return (state, to, None);
        }
        match parse_hex(&self.entry.1, signed) {
            HexParse::Incomplete => (state, to, None),
            HexParse::Invalid => (state, to, Some(Refused::NoNumber)),
            HexParse::TooSmall => (state, to, Some(Refused::TooSmall)),
            HexParse::TooLarge => (state, to, Some(Refused::TooLarge)),
            HexParse::Value(num) if num < least => (state, to, Some(Refused::TooSmall)),
            HexParse::Value(num) if num > most => (state, to, Some(Refused::TooLarge)),
            HexParse::Value(num) => (state, if state.changed { Some(num) } else { to }, None),
        }
    }

    /// Steps the keys take a focused hex number box: 16 (`0x10`) for each large step.
    fn hex_keys(&mut self) -> i128 {
        let mut key = |key: Key, mods: Mods| self.key(key, mods) as i128;
        let steps = key(Key::Up, Mods::NONE) - key(Key::Down, Mods::NONE);
        let large = key(Key::Up, Mods::SHIFT) - key(Key::Down, Mods::SHIFT) + key(Key::PageUp, Mods::NONE) - key(Key::PageDown, Mods::NONE);
        steps + 16 * large
    }
    /// Steps the wheel takes a focused hex number box: 16 (`0x10`) for each large step.
    fn hex_wheel(&mut self, state: &Response) -> i128 {
        let [wheel, large] = self.wheel_steps(state);
        wheel as i128 + 16 * large as i128
    }

    /// The part of both that knows the number type: how it is written, read and stored.
    /// Everything else is done once in `f64`, so a program pays for it once however many types
    /// it uses.
    fn number_of<T: Number>(&mut self, value: &mut T, range: Option<[T; 2]>, step: T, unit: &str) -> Response {
        let was = *value;
        let read: fn(Locale, &str) -> Option<f64> = |locale, typed| locale.read_number::<T>(typed).map(T::to_f64);
        let bounds = range.map(|range| range.map(T::to_f64));
        let (mut state, to, refused) = self.number_box(format_args!("{value}"), format_args!("{step}"), [was.to_f64(), step.to_f64()], bounds, unit, read);
        if let Some(to) = to {
            *value = T::from_f64(to);
        }
        let [least, most] = bounds.unwrap_or([f64::MIN, f64::MAX]);
        self.retell_as_value(&state, Role::SpinButton, [value.to_f64(), least, most].map(|part| part.clamp(f32::MIN as f64, f32::MAX as f64) as f32));
        self.tell_step(step.to_f64() as f32);
        if let Some(refused) = refused {
            // The end it is beyond, written as its type writes it.
            let beyond = range.filter(|_| refused != Refused::NoNumber).map(|[least, most]| if refused == Refused::TooSmall { least } else { most });
            self.refuse(&state, refused, &beyond.map_or(String::new(), |beyond| beyond.to_string()), state.changed, true);
        }
        state.changed = *value != was;
        self.again |= state.changed;
        state
    }

    /// A number box with the number `written` as its type writes it and `[value, step]` as
    /// `f64`; `read` parses its type from the typed text. Gives back the response, the new
    /// number if it changed, and why the text is refused, if it is.
    fn number_box(
        &mut self,
        written: Arguments,
        step_written: Arguments,
        [value, step]: [f64; 2],
        range: Option<[f64; 2]>,
        unit: &str,
        read: fn(Locale, &str) -> Option<f64>,
    ) -> (Response, Option<f64>, Option<Refused>) {
        let (t, locale) = (self.theme, self.locale_in_use());
        let [least, most] = range.unwrap_or([f64::MIN, f64::MAX]);
        // The unit lies over the box's end, which keeps that much clear of the text.
        self.el().flow(Flow::Stack).w(Length::Grow(1.0)).max(WIDEST, f32::INFINITY).open();
        if !unit.is_empty() {
            let wide = self.text_width(unit, t.font);
            self.text_margin(0.0, wide + 6.0);
        }
        // Up and Down are taken before the text box sees them: there they would move within its
        // line.
        let keys = if self.focus == self.next_id() { self.number_keys() } else { 0.0 };
        let state = self.entry_box(written, locale, "");
        if !unit.is_empty() {
            self.el().grow().pad((0.0, 0.0, 8.0, 0.0)).text(unit, t.font, t.text_dim).text_align(Align::End).show();
        }
        self.close();
        let mut to = None;
        // Steps from keys and wheel: the first to the next whole number of steps from the least
        // (or zero), the rest a step each. Written out afresh on the next run, replacing what
        // was typed.
        let steps = keys + self.number_wheel(&state);
        if steps != 0.0 {
            let on = steps_on(value, step_written, step, range.map_or(0.0, |_| least), steps);
            (to, self.entry.0, self.again) = (Some(on.clamp(least, most)), 0, true);
        }
        // Where a screen reader set a value, it is set.
        if let Some((_, set)) = self.reader_sets.take_if(|(of, _)| *of == state.id) {
            (to, self.entry.0) = (Some((set as f64).clamp(least, most)), 0);
        }
        // What is typed, and what of it is refused: a number just typed and in range is the
        // number now.
        if !(state.focused && self.entry.0 == state.id) {
            return (state, to, None);
        }
        let typed = self.entry.1.trim();
        let Some(number) = read(locale, typed) else {
            // What may still become a number is waited for: empty, a sign, "1." as a fraction
            // begins.
            let on_its_way = typed.is_empty() || read(locale, &format!("{typed}0")).is_some();
            return (state, to, (!on_its_way).then_some(Refused::NoNumber));
        };
        match number {
            _ if range.is_some() && number < least => (state, to, Some(Refused::TooSmall)),
            _ if range.is_some() && number > most => (state, to, Some(Refused::TooLarge)),
            _ => (state, if state.changed { Some(number) } else { to }, None),
        }
    }

    /// Steps the keys take a focused number box: ten for each large one.
    fn number_keys(&mut self) -> f64 {
        let mut key = |key: Key, mods: Mods| self.key(key, mods) as i32;
        let steps = key(Key::Up, Mods::NONE) - key(Key::Down, Mods::NONE);
        let large = key(Key::Up, Mods::SHIFT) - key(Key::Down, Mods::SHIFT) + key(Key::PageUp, Mods::NONE) - key(Key::PageDown, Mods::NONE);
        (steps + 10 * large) as f64
    }
    /// Steps the wheel takes the number box of `state`: ten for each large one.
    fn number_wheel(&mut self, state: &Response) -> f64 {
        let [wheel, large] = self.wheel_steps(state);
        (wheel + 10 * large) as f64
    }

    /// Says under box `of` why its text is refused (beyond an end: after the end written
    /// `beyond`), in a note over what is under it that takes no clicks; screen readers hear it
    /// when `just` typed. When `localize` is false, `beyond` is appended verbatim (for hex bounds).
    fn refuse(&mut self, of: &Response, refused: Refused, beyond: &str, just: bool, localize: bool) {
        let (t, words) = (self.theme, self.number_words);
        let mut said = String::from(words[refused as usize]);
        if !beyond.is_empty() {
            said.push(' ');
            if localize {
                self.locale_in_use().write_number(&mut said, beyond, true);
            } else {
                said.push_str(beyond);
            }
        }
        if just {
            self.announce(&said);
        }
        self.layer(of.id ^ REFUSED, Anchor::Under(of.rect, false), false, Color::NONE);
        self.el().pad((8.0, 4.0)).fill(t.raised).border(t.red, 1.0).radius(5.0).shadow(8.0).open();
        self.el().text(&said, t.small_font, t.text).show();
        self.close();
    }

    /// Wheel steps while the pointer is over `of` and it has focus: vertical, and sideways
    /// (Shift+wheel turns sideways); up or left is positive. A notch is a step, and less
    /// (touchpad) is a step too. Taken, it scrolls nothing.
    pub(crate) fn wheel_steps(&mut self, of: &Response) -> [i32; 2] {
        if !(of.hovered && of.focused) {
            return [0; 2];
        }
        let [across, down] = std::mem::take(&mut self.input.wheel);
        [down, across].map(|by| if by == 0.0 { 0 } else { -((by.abs() / 48.0).round().max(1.0) as i32) * by.signum() as i32 })
    }

    /// A text box for something the app does not hold as text (a number, a colour). Shows
    /// `value` (a number as Rust writes it, in `locale`'s digits and decimal mark) until typed
    /// into, then the typed text while focused, and `hint` while empty, which is also its name
    /// for screen readers. `changed` says it was just typed into: its text is then in
    /// `self.entry`.
    pub(crate) fn entry_box(&mut self, value: Arguments, locale: Locale, hint: &str) -> Response {
        let id = self.next_id();
        let (mine, fresh) = (self.focus == id, self.entry.0 != id);
        // The box being typed into has its own text; all others share one.
        let mut text = std::mem::take(if mine { &mut self.entry.1 } else { &mut self.scratch });
        if !mine || fresh {
            text.clear();
            let _ = text.write_fmt(value);
        }
        if (!mine || fresh) && (locale.decimal_point != '.' || locale.zero_digit != '0') {
            let rust = std::mem::take(&mut text);
            locale.write_number(&mut text, &rust, false);
        }
        // Typing in it starts or stops.
        if mine == fresh {
            self.entry.0 = if mine { id } else { 0 };
        }
        let state = self.edit_box(&mut text, hint, Kind::Line, WIDEST);
        *(if mine { &mut self.entry.1 } else { &mut self.scratch }) = text;
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Trial;

    struct HexApp {
        addr: u64,
        signed: i64,
        port: u16,
        byte: u8,
        locale: Option<Locale>,
    }

    impl Default for HexApp {
        fn default() -> Self {
            Self { addr: 0xDEAD_BEEF_CAFE_BABE, signed: i64::MIN, port: 0x002A, byte: 0x10, locale: None }
        }
    }

    fn hex_ui(app: &mut HexApp, ui: &mut Ui) {
        ui.locale = app.locale;
        ui.column().pad(12.0).gap(8.0).open();
        ui.label("Addr");
        ui.hex(&mut app.addr, 1);
        ui.label("Signed");
        ui.hex(&mut app.signed, 1);
        ui.label("Port");
        ui.hex_with(&mut app.port, None, 1, HexFormat::LOWER.width(4));
        ui.label("Byte");
        ui.hex_in(&mut app.byte, 0..=0xFF, 1);
        let _ = ui.button("Done");
        ui.close();
    }

    #[test]
    fn hex_box_is_lossless_for_64bit_signed_and_custom_formats() {
        let mut trial = Trial::new(HexApp::default(), hex_ui);
        assert_eq!(trial.find(Role::SpinButton, "Addr").value, "0xDEADBEEFCAFEBABE");
        assert_eq!(trial.find(Role::SpinButton, "Signed").value, "-0x8000000000000000");
        assert_eq!(trial.find(Role::SpinButton, "Port").value, "0x002a");
        assert_eq!(trial.find(Role::SpinButton, "Byte").value, "0x10");

        // Shift+Up steps by 0x10 (16) losslessly on a 64-bit u64.
        trial.press(Role::SpinButton, "Addr");
        trial.key("Shift+Up");
        assert_eq!(trial.app.addr, 0xDEAD_BEEF_CAFE_BACE);
        assert_eq!(trial.find(Role::SpinButton, "Addr").value, "0xDEADBEEFCAFEBACE");

        // Signed i64::MIN clamps at MIN on Down and steps cleanly on Up.
        trial.press(Role::SpinButton, "Signed");
        trial.key("Down");
        assert_eq!(trial.app.signed, i64::MIN);
        trial.key("Up");
        assert_eq!(trial.app.signed, i64::MIN + 1);
        trial.key("Ctrl+A");
        trial.type_text("-0x8000_0000_0000_0000");
        assert_eq!(trial.app.signed, i64::MIN);

        // Pasting with underscores parses cleanly and reformats on blur.
        trial.press(Role::SpinButton, "Addr");
        trial.ui.copy("0x1234_5678");
        trial.key("Ctrl+A");
        trial.key("Ctrl+V");
        assert_eq!(trial.app.addr, 0x1234_5678);
        trial.press(Role::Button, "Done");
        assert_eq!(trial.find(Role::SpinButton, "Addr").value, "0x12345678");

        // HexFormat::LOWER.width(4) preserves zero-padding and lowercase.
        trial.press(Role::SpinButton, "Port");
        trial.key("Shift+Up");
        assert_eq!(trial.app.port, 0x003A);
        assert_eq!(trial.find(Role::SpinButton, "Port").value, "0x003a");
        assert_eq!(HexFormat::UPPER.no_prefix().format_i128(0xFF), "FF");
        assert_eq!(HexFormat::UPPER.lowercase().width(4).format_i128(0xA), "0x000a");
    }

    #[test]
    fn hex_box_clamps_waits_on_intermediate_and_refuses_unmangled_bounds() {
        // Use a non-plain locale with Arabic-Indic digits and thousands separator to verify hex
        // boxes and their refusal bounds are never mangled by locale.write_number.
        let non_plain = Locale { zero_digit: '\u{0660}', thousands_separator: Some(','), ..Locale::PLAIN };
        let mut trial = Trial::new(HexApp { locale: Some(non_plain), ..Default::default() }, hex_ui);
        assert_eq!(trial.find(Role::SpinButton, "Byte").value, "0x10");

        // Intermediate inputs wait silently without showing a refusal note.
        trial.press(Role::SpinButton, "Signed");
        for partial in ["", "-", "0x", "-0x"] {
            trial.key("Ctrl+A");
            trial.key("Backspace");
            if !partial.is_empty() {
                trial.type_text(partial);
            }
            assert!(!trial.has(Role::Text, "Not a number"), "partial {partial:?} must not refuse");
        }

        // Invalid hex chars show refusal.
        trial.key("Ctrl+A");
        trial.type_text("0xGG");
        assert!(trial.has(Role::Text, "Not a number"));

        // Out-of-range value keeps previous byte and shows exact unmangled hex bound "At most 0xFF".
        trial.press(Role::SpinButton, "Byte");
        trial.key("Ctrl+A");
        trial.type_text("0x120");
        assert_eq!(trial.app.byte, 0x10);
        assert!(trial.has(Role::Text, "At most 0xFF"), "dump:\n{}", trial.dump());

        // Stepping clamps cleanly to 0xFF.
        trial.key("Ctrl+A");
        trial.type_text("0xF8");
        assert_eq!(trial.app.byte, 0xF8);
        trial.key("Shift+Up");
        assert_eq!(trial.app.byte, 0xFF);
    }
}
