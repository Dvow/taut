//! The interface, as an app describes it.
//!
//! There is no widget tree to keep in sync with the app's data. Whenever something happens (a
//! click, a key, new data), the app runs one function that says what the window shows now, top
//! to bottom, from its own state:
//!
//! ```ignore
//! ui.row().gap(8.0).open();
//! ui.label("3 notes changed");
//! if ui.button("Save all").clicked {
//!     save_all();
//! }
//! ui.close();
//! ```
//!
//! A box is opened, what follows goes into it, and it is closed: nothing nests in the code. A
//! run only records boxes. If the record asks for the same layout as the run before, nothing is
//! laid out again, and only what looks different is redrawn. The little that must outlive a run
//! (a list's scroll, a text box's cursor) is kept here under its box's id.
use crate::accessibility::{AccessNode, Note};
use crate::canvas::{Canvas, halve};
use crate::color::Color;
use crate::color_picker::Picking;
use crate::date::{CalendarWords, Shown};
use crate::event::{Button, Cursor, Event, Key, Mods};
use crate::file_dialog::FileDialogRequest;
use crate::geom::{Corners, Insets, Point, Rect, Size, pt, rect};
use crate::id::{ById, Id, fold, hash, stir};
use crate::layout::{Align, BoxTransform, Content, EXTRA_BORDERS, EXTRA_RADII, EXTRA_SHADOW, EXTRA_TRANSFORM, FROZEN, Flow, Frame, NONE, PAGE, Shadow, Spec, Tree, fade_key};
use crate::locale::Locale;
use crate::paint::{Mask, Painter, bar, bar_id};
use crate::platform::{Clipboard, Renderer, WindowPlacement};
use crate::second_window::Kept;
use crate::slots::Slots;
use crate::table::Track;
use crate::text::{Font, Line, TextSystem};
use crate::text_edit::Edit;
use crate::theme::Theme;
use crate::visible_boxes::VisibleBoxes;
use std::cell::Cell;
use std::collections::HashMap;
use std::time::Duration;

/// Two presses this close together are a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);
/// How many separate dirty regions a run keeps (more are merged), and how close two changes
/// must be to merge.
const PLACES: usize = 4;
const NEAR: f32 = 8.0;
/// Tells a popup's layer apart from the box that opens it.
const POPUP: Id = 0x0707_0b0b_0707_0b0b;
/// The most passes one run describes the window in. Each may reveal something for the next to
/// show: a click, a key, a scroll box getting its bar, a measured room or list rows, a box
/// staying at its end; and these can chain.
const GOES: usize = 8;
/// The page's id: the root box of every window's interface, holding everything not layered over
/// it.
pub(crate) const PAGE_ID: Id = 1;
/// How far Left or Right scrolls sideways with nothing focused: a line, a third of a wheel notch.
pub(crate) const LINE: f32 = 16.0;
/// The height of a layer over every panel: a menu, a tooltip, a dialog.
const OVER: u64 = 1 << 32;
/// Salt separating [`Ui::memo`] slot ids from sibling box ids.
const MEMO_SALT: u64 = 0x6d65_6d6f_5f73_6c6f;

/// A small shape drawn in the surrounding text colour, given as an SVG path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Icon {
    /// The shape, as SVG path data.
    pub path: &'static str,
    /// The side of the square the path was drawn in.
    pub view: f32,
    /// Stroke width in path units; 0 for a filled shape.
    pub stroke: f32,
}

impl Icon {
    /// A stroked icon in a 16×16 square, as most icon sets are.
    pub const fn line(path: &'static str) -> Self {
        Icon { path, view: 16.0, stroke: 1.5 }
    }
    /// A filled icon in a 16×16 square.
    pub const fn solid(path: &'static str) -> Self {
        Icon { path, view: 16.0, stroke: 0.0 }
    }
    /// Its look as a number: its path and how it is drawn. (One path may show filled and
    /// stroked, and in another square: each is another look.)
    fn look(self) -> u64 {
        fold(self.path.as_ptr() as u64, (self.stroke.to_bits() as u64) << 32 | self.view.to_bits() as u64)
    }
}

/// A picture the interface keeps, to show wherever asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[doc(alias("image", "texture", "bitmap"))]
pub struct Picture(pub(crate) u32);

/// Pixel storage for a kept picture: either an owned buffer or a caller-shared `Arc<[u32]>`.
pub(crate) enum Pixels {
    Owned(Vec<u32>),
    Shared(std::sync::Arc<[u32]>),
}

impl std::ops::Deref for Pixels {
    type Target = [u32];
    #[inline]
    fn deref(&self) -> &[u32] {
        match self {
            Pixels::Owned(v) => v,
            Pixels::Shared(s) => s,
        }
    }
}

#[cfg(test)]
impl PartialEq<Vec<u32>> for Pixels {
    fn eq(&self, other: &Vec<u32>) -> bool {
        &**self == other.as_slice()
    }
}

impl Pixels {
    /// Ensures owned writable storage (used only by video GPU readback).
    #[cfg(all(feature = "video", feature = "gpu-draw", not(target_family = "wasm")))]
    fn as_owned_mut(&mut self) -> &mut Vec<u32> {
        if let Pixels::Shared(s) = self {
            *self = Pixels::Owned(s.to_vec());
        }
        match self {
            Pixels::Owned(v) => v,
            Pixels::Shared(_) => unreachable!(),
        }
    }
}

/// A kept picture: pixels in rows of `width`, and how often they were replaced.
pub(crate) struct Stored {
    pub width: usize,
    pub pixels: Pixels,
    pub(crate) version: u32,
    /// The `Ui::run_gen` pass on which this picture was last referenced by a box or scene.
    pub(crate) last_run: u64,
    /// Smaller copies, each half as wide and high as the one before, with their widths: made
    /// when the picture is first shown that small (mipmaps).
    smaller: Vec<(usize, Vec<u32>)>,
    /// An icon's other images, each made for a smaller size, smallest last.
    icon_images: Vec<IconImage>,
    /// How pixels are chosen at a smaller size (see `mip_level`): set when a picture is handed
    /// over, so a program with none carries no mipmap code.
    pick: for<'a> fn(&'a mut Stored, f32, f32) -> (&'a [u32], usize),
    /// A video's frame left on the GPU, which this picture shows: its pixels are read back
    /// only where the CPU draws it.
    #[cfg(all(feature = "video", feature = "gpu-draw", not(target_family = "wasm")))]
    pub frame: Option<crate::video::FrameOnGpu>,
}

/// An icon's image made for a size, and its smaller copies (as `Stored` has).
struct IconImage {
    width: usize,
    pixels: Vec<u32>,
    smaller: Vec<(usize, Vec<u32>)>,
}

impl Stored {
    /// The pixels to draw the picture from where it shows `wide` by `high` pixels, and their
    /// row length. An icon's image is the smallest made for at least that size, as the systems
    /// pick (else its own, the largest); then of it, the smallest copy no smaller than shown.
    /// (So a large photo shown small is drawn from about as many pixels as show, each averaging
    /// all of the photo under it.)
    pub fn shown(&mut self, wide: f32, high: f32) -> (&[u32], usize) {
        (self.pick)(self, wide, high)
    }
    fn pick_shown(&mut self, wide: f32, high: f32) -> (&[u32], usize) {
        #[cfg(all(feature = "video", feature = "gpu-draw", not(target_family = "wasm")))]
        self.read_frame();
        let fits = |image: &&mut IconImage| image.width as f32 >= wide && (image.pixels.len() / image.width.max(1)) as f32 >= high;
        match self.icon_images.iter_mut().rev().find(fits) {
            Some(image) => mip_level(&image.pixels, image.width, &mut image.smaller, wide, high),
            None => mip_level(&self.pixels, self.width, &mut self.smaller, wide, high),
        }
    }
    /// Reads the frame this picture shows back into its pixels, where they don't hold it yet.
    #[cfg(all(feature = "video", feature = "gpu-draw", not(target_family = "wasm")))]
    fn read_frame(&mut self) {
        let Some(frame) = self.frame.as_mut().filter(|frame| !frame.read) else { return };
        frame.read = frame.read_into(self.pixels.as_owned_mut());
        self.smaller.clear();
    }
}

/// The smallest of `pixels` (rows of `width`) and their `smaller` copies no smaller than `wide`
/// by `high`, and its row length. Copies are made as first needed.
fn mip_level<'a>(pixels: &'a [u32], width: usize, smaller: &'a mut Vec<(usize, Vec<u32>)>, wide: f32, high: f32) -> (&'a [u32], usize) {
    let (mut across, mut down, mut halved) = (width, pixels.len() / width.max(1), 0);
    while across as f32 >= 2.0 * wide && down as f32 >= 2.0 * high && across > 1 && down > 1 {
        if halved == smaller.len() {
            let (from, from_width) = smaller.last().map_or((pixels, width), |(width, pixels)| (&pixels[..], *width));
            let half = halve(from, from_width);
            smaller.push(half);
        }
        (across, down, halved) = (across.div_ceil(2), down.div_ceil(2), halved + 1);
    }
    match smaller.get(halved.wrapping_sub(1)) {
        Some((width, pixels)) => (pixels, *width),
        None => (pixels, width),
    }
}

/// Decodes a picture file: its width and pixels. PNG, JPEG, GIF, WebP, BMP or ICO, told apart
/// by their first bytes. (An animation's first frame; an icon's largest picture.) Nothing if
/// none of these, or damaged.
pub(crate) fn read_picture(file: &[u8]) -> Option<(usize, Vec<u32>)> {
    match file {
        [0xFF, 0xD8, ..] => crate::jpeg::decode(file),
        [b'G', b'I', b'F', ..] => crate::gif::decode(file),
        [b'R', b'I', b'F', b'F', ..] => crate::webp::decode(file),
        [b'B', b'M', ..] => crate::bmp::decode(file),
        [0, 0, 1 | 2, 0, ..] => crate::bmp::decode_icon(file),
        _ => crate::png::decode(file),
    }
}

/// What the user is doing with a box.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Response {
    /// The box's id, stable from run to run.
    pub id: Id,
    /// Where it was at the last layout (its visible part).
    pub rect: Rect,
    /// The pointer is over it (and over nothing on top of it).
    pub hovered: bool,
    /// The pointer is over it or over something lying on or in it: a button in a row, for the
    /// row. Not while something of another layer lies between: a menu, a dialog, a notice.
    /// (What a row uses to show its buttons under the pointer.)
    pub contains_pointer: bool,
    /// The left button went down on it and is still down.
    pub pressed: bool,
    /// It was clicked: the left button went down and came up on it.
    ///
    /// A click automatically schedules another description pass before painting, so changing app
    /// state inside `if response.clicked { ... }` updates earlier widgets on the same frame
    /// without calling [`Ui::rerun`].
    pub clicked: bool,
    /// The right button went down on it.
    pub right_clicked: bool,
    /// The middle button went down on it.
    ///
    /// Like [`clicked`](Self::clicked), a middle click automatically schedules another description
    /// pass before painting so state changes (closing a tab, opening in a new tab) reflect on the
    /// same frame without calling [`Ui::rerun`].
    pub middle_clicked: bool,
    /// It was clicked a second time in quick succession.
    pub double_clicked: bool,
    /// It has keyboard focus.
    pub focused: bool,
    /// The user changed its value: a text box's text, a check box's state.
    ///
    /// Built-in mutating widgets already schedule an automatic rerun before painting when they
    /// change, so reacting to `response.changed` does not need a manual [`Ui::rerun`].
    pub changed: bool,
}

/// A key pressed or text typed, in order.
pub(crate) enum Stroke {
    Key(Key, Mods),
    Text(String),
    /// What an input method deleted around the focused box's selection (Android).
    #[cfg(any(target_os = "android", test))]
    DeleteAround(crate::text_edit::DeleteAround),
    /// What the system's keyboard did to the focused text box (iOS).
    #[cfg(target_os = "ios")]
    Replace(Box<crate::text_edit::Replace>),
}

#[derive(Default)]
pub(crate) struct Input {
    pub pointer: Option<Point>,
    /// It moved since the last run.
    pub moved: bool,
    /// Left, right, middle, back, forward: held, pressed since the last run, released since the last run.
    pub down: [bool; 5],
    pub pressed: [bool; 5],
    pub released: [bool; 5],
    /// The modifiers at the last press, its click count (1 to 3), and its time and place.
    pub mods: Mods,
    pub clicks: u8,
    last_press: (Duration, Point),
    /// How far the wheel turned since the last run: units right and down. (A part stepping by
    /// the wheel consumes it, and nothing scrolls by it then.)
    pub wheel: [f32; 2],
    pub strokes: Vec<Stroke>,
    /// Tab, or `Ui::move_focus`, moved focus since the last run: `Some(true)` with Shift, backward.
    /// (Kept through the passes of a run.)
    pub tabbed: Option<bool>,
    /// The keys down now; and whether that was asked during the last run (only then does a key
    /// release run the interface).
    pub held: Vec<Key>,
    pub held_asked: bool,
}

/// An open box: what is described now goes into it.
pub(crate) struct Open {
    pub at: u32,
    /// How many children it has so far.
    pub children: u32,
    /// `fold(ID_INIT, specs[at].id)`: half-hashed parent id for child ids.
    pub id_seed: u64,
    /// Closing it closes its parent too: the layer under a dialog's own box.
    pub with_parent: bool,
    /// The index of the layer it lies in.
    pub layer: u32,
    /// The table it is in: its columns' range in the list of them.
    pub columns: [u32; 2],
    /// Its children are a table row's cells: each takes the next column.
    pub cells: bool,
    /// Its children are a long list's rows, each this tall; 0 when not. And the list's row
    /// count.
    pub row: f32,
    pub count: u32,
    /// Where in the app's code it was opened, to report when it is never closed.
    #[cfg(debug_assertions)]
    pub opened: &'static std::panic::Location<'static>,
}

/// Where a layer's box goes.
#[derive(Clone, Copy)]
pub(crate) enum Anchor {
    /// Where layout puts it: the window's middle.
    Middle,
    /// Under this box (over it, where only that has room): left edges aligned, or centred.
    Under(Rect, bool),
    /// Beside this box: to its right, or left where only that has room.
    Beside(Rect),
    /// With its corner here.
    At(Point),
    /// In a window corner, or an edge's middle: across and down.
    Corner(Align, Align),
}

impl Anchor {
    /// Where the corner of a `w` by `h` box goes in a window of size `room`; nothing where
    /// layout placed it already.
    fn corner(self, [w, h]: [f32; 2], room: Size) -> Option<[f32; 2]> {
        let edge = 4.0;
        // Kept inside the window, a little off its edges.
        let fits = |at: f32, long: f32, room: f32| at.min(room - long - edge).max(edge).round();
        match self {
            Anchor::Middle => None,
            Anchor::At(corner) => Some([corner.x.round(), corner.y.round()]),
            Anchor::Corner(across, down) => {
                let along = |to: Align, long: f32, room: f32| [0.0, (room - long) / 2.0, room - long][(to as usize).min(2)].max(0.0).round();
                Some([along(across, w, room.w), along(down, h, room.h)])
            }
            // Under the box with left edges aligned (or right edges, where only that fits);
            // above it where there is room there and none below.
            Anchor::Under(by, centred) => {
                let left = by.x + w + edge <= room.w || by.right() - w < edge;
                let x = [by.x + (by.w - w) / 2.0, by.right() - w, by.x][if centred { 0 } else { 1 + left as usize }];
                let under = by.bottom() + edge;
                let below = under + h + edge <= room.h || by.y - edge - h < edge;
                Some([fits(x, w, room.w), fits(if below { under } else { by.y - edge - h }, h, room.h)])
            }
            // To its right, first row level with the box; to its left where only that has room.
            Anchor::Beside(by) => {
                let right = by.right() + w + edge <= room.w || by.x - w < edge;
                Some([fits(if right { by.right() } else { by.x - w }, w, room.w), fits(by.y - 5.0, h, room.h)])
            }
        }
    }
}

/// Something over the page: a panel, a menu, a tooltip, a dialog. (The page is the first.)
pub(crate) struct Layer {
    root: u32,
    pub anchor: Anchor,
    /// It blocks the pointer from what is under it.
    blocks: bool,
    /// It keeps the keyboard to itself and what lies over it.
    pub keys: bool,
    /// Its popup nesting depth: 0 for no popup.
    pub depth: u32,
    /// Its height: layers are walked from lowest up. And its rank in that order, once all are
    /// known.
    pub height: u64,
    rank: u32,
}

/// An open floating box. One can open from another: a submenu.
#[derive(Clone, Copy)]
pub(crate) struct Popup {
    pub id: Id,
    pub anchor: Rect,
    /// What had focus before, to give it back.
    back: Id,
    /// It opens beside its box, not under it.
    pub beside: bool,
    /// It hangs from a menu bar: while it is open, the pointer opens the others just by
    /// entering them.
    pub bar: bool,
    /// It opened by hovering onto its menu-bar button from another open menu: the immediate
    /// left press on that same button keeps it open instead of closing it.
    pub hover_opened: bool,
    /// The blocking backdrop layer's id (`id ^ POPUP` or `id ^ POPOVER`) for a depth-0 popup.
    pub backdrop: Id,
}

/// A box in a group Tab stops at once and the arrows move within (roving tabindex): a radio
/// button among its choice, a tab in its row. Its group; its id; whether Tab stops at it (the
/// selected one, else the first); and whether the arrows select what they move to, as among
/// radio buttons with all four arrows (among tabs Left and Right move, Home and End go to the
/// ends).
#[derive(Clone, Copy)]
pub(crate) struct Rover {
    pub group: u64,
    pub id: Id,
    pub stop: bool,
    pub selects: bool,
}

/// The scroll bar gutter of a box scrolled vertically by a bar: whether the bar's track is
/// kept free; how many times in a row that flipped; and the size the box must leave before it
/// flips again (see `Ui::update_gutter`).
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct Gutter {
    pub reserved: bool,
    flips: u8,
    pinned: [f32; 2],
}

/// What a part read of the last layout: the room box `within` has, and how far down in it box
/// `at` starts. Compared with this run's layout.
pub(crate) struct Measure {
    pub at: u32,
    pub within: u32,
    /// Its id, from run to run.
    pub id: Id,
    pub read: [f32; 3],
}

/// Adds `area` to the dirty regions: into one it touches or is near, else as a new one while
/// there is room, and into the last when there is not.
fn take_in(places: &mut Vec<Rect>, area: Rect) {
    if area.is_empty() {
        return;
    }
    let near = places.iter().position(|place| !place.grow(NEAR).intersect(area).is_empty());
    match near.or((places.len() >= PLACES).then(|| places.len() - 1)) {
        Some(at) => places[at] = places[at].union(area),
        None => places.push(area),
    }
}

/// Two regions that touch or are near: the first first.
fn touching(places: &[Rect]) -> Option<(usize, usize)> {
    for one in 0..places.len() {
        for other in one + 1..places.len() {
            if !places[one].grow(NEAR).intersect(places[other]).is_empty() {
                return Some((one, other));
            }
        }
    }
    None
}

/// Widens dirty regions to cover any visible transformed box whose untransformed or transformed
/// area overlaps a change, so animated children inside a rotated/scaled parent redraw cleanly.
#[cold]
#[inline(never)]
fn expand_transforms(tree: &Tree, boxes: &[crate::visible_boxes::VisibleBox], window: Rect, places: &mut Vec<Rect>, dirty: &mut Rect) {
    let tfs = boxes.iter().filter(|seen| !seen.leaving && tree.specs[seen.at as usize].extra & EXTRA_TRANSFORM != 0);
    let mut extra = Vec::new();
    for seen in tfs {
        if places.iter().any(|place| !place.intersect(seen.area).is_empty() || !place.intersect(seen.rect).is_empty()) {
            extra.push(seen.area);
        }
    }
    for rect in extra {
        *dirty = dirty.union(rect);
        take_in(places, rect.intersect(window));
    }
}

/// Folds cold per-box visual styles (`EXTRA_*`) into a box's look hash.
#[cold]
#[inline(never)]
fn extra_hash(tree: &Tree, at: u32, extra: u8) -> u64 {
    let mut h = extra as u64;
    if extra & EXTRA_RADII != 0 {
        let c = tree.corners_of(at).array();
        h = fold(h, hash(c.map(f32::to_bits)));
    }
    if extra & EXTRA_BORDERS != 0
        && let Some((color, s)) = tree.border_sides_of(at)
    {
        h = fold(h, hash((color.0, [s.left, s.top, s.right, s.bottom].map(f32::to_bits))));
    }
    if extra & EXTRA_SHADOW != 0
        && let Some(sh) = tree.shadow_of(at)
    {
        h = fold(h, hash((sh.color.0, sh.offset.map(f32::to_bits), sh.blur.to_bits(), sh.spread.to_bits(), sh.inset)));
    }
    if extra & EXTRA_TRANSFORM != 0
        && let Some(tf) = tree.transform_of(at)
    {
        h = fold(h, hash((tf.scale.map(f32::to_bits), tf.rotate.to_bits())));
    }
    h
}

/// Widens dirty regions to cover any visible backdrop-blur box whose rect overlaps a change.
#[cold]
#[inline(never)]
fn expand_backdrop_blurs(tree: &Tree, boxes: &[crate::visible_boxes::VisibleBox], window: Rect, places: &mut Vec<Rect>, dirty: &mut Rect) {
    let mut extra = Vec::new();
    for _ in 0..2 {
        extra.clear();
        let blurs = boxes.iter().filter(|seen| !seen.leaving && tree.specs[seen.at as usize].blur > 0);
        extra.extend(blurs.filter(|seen| places.iter().any(|place| !place.intersect(seen.rect).is_empty())).map(|seen| seen.rect));
        if extra.is_empty() {
            break;
        }
        for rect in &extra {
            *dirty = dirty.union(*rect);
            take_in(places, rect.intersect(window));
        }
    }
}

/// What changed when nothing moved: each box whose look differs from what was on screen.
fn find_changed(marks: &[(u64, Rect)], shown: &[(u64, Rect)], note: &mut impl FnMut(Rect)) {
    for (&(look, area), &(before, was)) in marks.iter().zip(shown.iter()) {
        if look != before {
            note(area);
            if was != area {
                note(was);
            }
        }
    }
}

/// The hash of `strings[start..end]`, reusing the cached value from `hashes` while `strings`
/// and the visible boxes have not changed.
#[inline(always)]
fn text_hash(strings: &str, start: u32, end: u32, reuse: bool, hashes: &mut Vec<(u32, u32, u64)>, cursor: &mut usize) -> u64 {
    if reuse {
        let at = *cursor;
        *cursor = at + 1;
        if let Some(&(s, e, h)) = hashes.get(at)
            && s == start
            && e == end
        {
            return h;
        }
    }
    let h = hash(&strings[start as usize..end as usize]);
    if !reuse {
        hashes.push((start, end, h));
    }
    h
}

/// What changed when the visible boxes differ from those on screen (something came, went or
/// moved): each look is counted against how often it was on screen. Notes what every box with a
/// new look draws on, and what every vanished look drew on.
fn find_moved(counts: &mut ById<i32>, marks: &[(u64, Rect)], shown: &[(u64, Rect)], note: &mut impl FnMut(Rect)) {
    counts.clear();
    for (look, _) in shown {
        *counts.entry(*look).or_default() += 1;
    }
    // A look on screen before and still is cancels out; what is left here is new.
    for (look, area) in marks {
        match counts.get_mut(look) {
            Some(n) if *n > 0 => *n -= 1,
            _ => note(*area),
        }
    }
    // And what is left of what was on screen is gone.
    for (look, area) in shown {
        if let Some(n) = counts.get_mut(look).filter(|n| **n > 0) {
            *n -= 1;
            note(*area);
        }
    }
}

/// How far box `there` is from `here` for an arrow along `axis`, forward or back: the gap that
/// way plus twice the offset across, so what lies straight on wins. Nothing for a box not lying
/// that way: one starting before `here`'s middle, or ending within it.
fn away(here: Rect, there: Rect, axis: usize, forward: bool) -> Option<f32> {
    let along = |r: Rect, axis: usize| if axis == 0 { [r.x, r.right()] } else { [r.y, r.bottom()] };
    // For a backward arrow everything is mirrored, so further is more.
    let turned = |[from, to]: [f32; 2]| if forward { [from, to] } else { [-to, -from] };
    let ([from, to], [near, far]) = (turned(along(here, axis)), turned(along(there, axis)));
    let ([low, high], [left, right]) = (along(here, 1 - axis), along(there, 1 - axis));
    (near >= (from + to) / 2.0 && far > to).then(|| (near - to).max(0.0) + 2.0 * (left - high).max(low - right).max(0.0))
}

/// Whether two keys refer to the same physical letter (case-insensitive for ASCII chars).
fn same_key(a: Key, b: Key) -> bool {
    a == b || matches!((a, b), (Key::Char(x), Key::Char(y)) if x.eq_ignore_ascii_case(&y))
}

/// Spring stiffness and damping for [`Ui::spring`]: higher `stiffness` pulls faster toward the
/// target; higher `damping` settles with less overshoot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    /// Pull toward the target (per second squared).
    pub stiffness: f32,
    /// Resistance to velocity (per second).
    pub damping: f32,
}

impl Spring {
    /// Crisp, responsive motion with almost no overshoot.
    pub const SNAPPY: Self = Self { stiffness: 320.0, damping: 28.0 };
    /// Gentle, critically damped motion with no overshoot.
    pub const SMOOTH: Self = Self { stiffness: 180.0, damping: 27.0 };
    /// Playful motion with a noticeable bounce.
    pub const BOUNCY: Self = Self { stiffness: 260.0, damping: 14.0 };
    /// Custom stiffness and damping.
    pub const fn new(stiffness: f32, damping: f32) -> Self {
        Self { stiffness, damping }
    }
}

impl Default for Spring {
    fn default() -> Self {
        Self::SNAPPY
    }
}

/// A number moving toward a target on a damped spring (`Ui::spring`).
struct SpringState {
    value: f32,
    velocity: f32,
    at: Duration,
    asked: bool,
}

impl SpringState {
    /// Advances the spring to `now` toward `target` in stable fixed substeps; returns whether it
    /// is still moving.
    fn step(&mut self, now: Duration, target: f32, spring: Spring) -> bool {
        let mut dt = now.saturating_sub(self.at).as_secs_f32().min(0.1);
        self.at = now;
        let (k, c) = (spring.stiffness.max(1.0), spring.damping.max(0.1));
        while dt > 0.0 {
            let h = dt.min(1.0 / 240.0);
            let acc = (target - self.value) * k - self.velocity * c;
            self.velocity += acc * h;
            self.value += self.velocity * h;
            dt -= h;
        }
        if (self.value - target).abs() < 1e-3 && self.velocity.abs() < 1e-2 {
            (self.value, self.velocity) = (target, 0.0);
            return false;
        }
        true
    }
}

/// A number animating from one value to another (`Ui::animate`).
struct Tween {
    from: f32,
    to: f32,
    since: Duration,
    /// It was asked for this run. (One not asked is forgotten at run end.)
    asked: bool,
}

/// Where focus goes in a box a key scrolled: onto what is now where the focused box stood (Page
/// Up, Page Down), or the first or last box (Home, End; and Page Up or Down where it could
/// scroll no further).
#[derive(Clone, Copy, Debug)]
enum Paged {
    At(f32),
    First,
    Last,
}

impl Tween {
    /// Where it is at `now`, the transition taking `over`: fast, easing to a stop.
    fn at(&self, now: Duration, over: Duration) -> f32 {
        let left = 1.0 - (now.saturating_sub(self.since).as_secs_f32() / over.as_secs_f32().max(1e-6)).min(1.0);
        self.to + (self.from - self.to) * left * left * left
    }
}

/// Side-effect snapshot taken around a [`Ui::memo`] miss: any delta marks the subtree uncacheable
/// so timers, popups, tables, custom shapes, HDR brightness, or unbalanced boxes stay live.
#[derive(PartialEq, Eq)]
struct MemoSnap {
    open: usize,
    id_scopes: usize,
    layers: usize,
    popups: usize,
    popup_triggers: usize,
    wake_calls: u32,
    again: bool,
    rovers: usize,
    tracks: usize,
    follows: usize,
    measures: usize,
    bar: usize,
    typed_in: Option<u32>,
    shapes_used: usize,
    pointer_shown: bool,
    moves_wanted: bool,
    title_bar: Id,
    maximize_button: Id,
    takes_tab: [Id; 2],
    dialog_escape: Option<Id>,
    touch_dragged: usize,
    touch_zooms: usize,
    asks_lists: usize,
    scroll_requests: usize,
    into_view: Id,
    seconds: usize,
    notified: usize,
    docks: usize,
    dock_bars: usize,
    pan_zoom: usize,
    held_asked: bool,
    enabled: bool,
    join_next: bool,
    cells_next: bool,
    cursor: Cursor,
    notes: usize,
    dragging: Option<(Id, u64)>,
    title_set: bool,
    quit: bool,
    on_top_set: bool,
    forward: bool,
    file_ask_set: bool,
    announced: usize,
    recording_key: Id,
    #[cfg(feature = "hdr")]
    hdr_bright: usize,
}

/// The interface of one window: what an app describes its window to whenever something happens,
/// and what reports what the user does with each box. See the guide.
///
/// A [`Ui`] stays on the thread that created it: it is neither `Send` nor `Sync`, as the system
/// windows, fonts and clipboard it reaches belong to that thread. Long work goes to another
/// thread, which wakes the window when done ([`Waker`](crate::Waker)).
///
/// # Method index
///
/// | Category | Key methods |
/// |---|---|
/// | Layout & boxes | [`el`](Self::el), [`row`](Self::row), [`column`](Self::column), [`wrapping_row`](Self::wrapping_row), [`grid`](Self::grid), [`spacer`](Self::spacer), [`close`](Self::close), [`scope`](Self::scope), [`memo`](Self::memo) |
/// | Text & display | [`label`](Self::label), [`note`](Self::note), [`paragraph`](Self::paragraph), [`link`](Self::link), [`icon`](Self::icon), [`separator`](Self::separator), [`progress`](Self::progress), [`spinner`](Self::spinner), [`banner`](Self::banner), [`card`](Self::card), [`tag`](Self::tag) |
/// | Buttons & toggles | [`button`](Self::button), [`primary_button`](Self::primary_button), [`button_with_icon`](Self::button_with_icon), [`icon_button`](Self::icon_button), [`toggle`](Self::toggle), [`checkbox`](Self::checkbox), [`checkbox_mixed`](Self::checkbox_mixed), [`switch`](Self::switch), [`radio`](Self::radio), [`segmented`](Self::segmented), [`split_button`](Self::split_button) |
/// | Value inputs | [`slider`](Self::slider), [`range`](Self::range), [`drag_value`](Self::drag_value), [`number`](Self::number), [`number_in`](Self::number_in), [`hex`](Self::hex), [`hex_in`](Self::hex_in), [`hex_with`](Self::hex_with), [`keystroke_box`](Self::keystroke_box), [`combo`](Self::combo), [`color_picker`](Self::color_picker), [`date`](Self::date), [`time`](Self::time) |
/// | Text & code editors | [`text_box`](Self::text_box), [`password_box`](Self::password_box), [`text_area`](Self::text_area), [`search`](Self::search), [`code_editor`](Self::code_editor), [`rich_editor`](Self::rich_editor), [`markdown`](Self::markdown) |
/// | Navigation & structure | [`tabs`](Self::tabs), [`fold`](Self::fold), [`tree`](Self::tree), [`tree_with`](Self::tree_with), [`tree_view`](Self::tree_view), [`tree_view_with`](Self::tree_view_with), [`breadcrumbs`](Self::breadcrumbs), [`pagination`](Self::pagination), [`steps`](Self::steps), [`splitter`](Self::splitter) |
/// | Data & large views | [`list`](Self::list), [`list_with`](Self::list_with), [`rows_with`](Self::rows_with), [`table`](Self::table), [`table_with`](Self::table_with), [`tree_table`](Self::tree_table), [`tree_table_with`](Self::tree_table_with), [`tile_grid`](Self::tile_grid), [`chart`](Self::chart), [`plot_lines`](Self::plot_lines), [`plot_bars`](Self::plot_bars), [`graph_with`](Self::graph_with), [`pan_zoom_with`](Self::pan_zoom_with) |
/// | Creative controls | [`knob`](Self::knob), [`xy_pad`](Self::xy_pad), [`curve_editor`](Self::curve_editor), [`timeline`](Self::timeline) |
/// | Menus, popups & overlays | [`menu_bar_with`](Self::menu_bar_with), [`menu_button_with`](Self::menu_button_with), [`menu_item`](Self::menu_item), [`menu_checkbox`](Self::menu_checkbox), [`context_menu_with`](Self::context_menu_with), [`tooltip`](Self::tooltip), [`popover_with`](Self::popover_with), [`popup_with`](Self::popup_with), [`dialog_with`](Self::dialog_with), [`notice`](Self::notice), [`command_palette`](Self::command_palette) |
/// | Windows, panels & docks | [`window`](Self::window), [`window_with`](Self::window_with), [`frameless_window_with`](Self::frameless_window_with), [`title_bar`](Self::title_bar), [`window_controls`](Self::window_controls), [`panel_with`](Self::panel_with), [`dock_with`](Self::dock_with), [`docked_with`](Self::docked_with), [`tool_bar_with`](Self::tool_bar_with), [`file_dialog`](Self::file_dialog) |
/// | Input, focus & reruns | [`interact`](Self::interact), [`press`](Self::press), [`key`](Self::key), [`keys`](Self::keys), [`typed`](Self::typed), [`focus`](Self::focus), [`set_focus`](Self::set_focus), [`take_tab`](Self::take_tab), [`set_enabled`](Self::set_enabled), [`with_enabled`](Self::with_enabled), [`rerun`](Self::rerun), [`wake_after`](Self::wake_after), [`animate`](Self::animate), [`spring`](Self::spring) |
/// | Media, assets & host | [`add_picture_file`](Self::add_picture_file), [`add_drawing`](Self::add_drawing), [`add_animation`](Self::add_animation), [`add_mesh`](Self::add_mesh), [`set_fonts`](Self::set_fonts), [`channel`](Self::channel), [`copy`](Self::copy), [`clipboard`](Self::clipboard), [`set_title`](Self::set_title), [`quit`](Self::quit) |
pub struct Ui {
    /// The colours and sizes everything is drawn with. Change any of it at any time.
    pub theme: Theme,
    /// The context menus' labels: cut, copy, paste, select all; on a misspelled word, add to
    /// dictionary and ignore (see [`check_spelling`](Ui::check_spelling)); on a document's link,
    /// copy link. Translate them for other languages.
    pub edit_words: [&'static str; 7],
    /// The placeholder of a `combo`'s search box.
    pub search_word: &'static str,
    /// The code editor bars' labels: find, replace with, match case, whole word, replace,
    /// replace all, go to line, the word between two numbers ("3 of 12"), next, previous,
    /// close. Translate them for other languages.
    pub code_words: [&'static str; 11],
    /// The names of icon-only buttons on tool bars, docks and panels.
    pub frame_words: crate::popups::FrameWords,
    /// What menus, tool bars, popovers, panels and docks keep between runs.
    pub(crate) frame: crate::popups::Framing,
    /// A number box's rejection notes: not a number, below the least (followed by it), above
    /// the most.
    pub number_words: [&'static str; 3],
    /// How dates, times and numbers are formatted: none for the system's way
    /// ([`Locale::of_the_system()`](Locale::of_the_system)), or the app's own.
    pub locale: Option<Locale>,
    /// The labels web- and phone-style parts use (a breadcrumb's "More", a tag's "Remove",
    /// pagination buttons), and the names of a range slider's knobs: English until an app sets
    /// its own.
    pub widget_words: crate::web_widgets::WidgetWords,
    /// The open dropdown list being filtered by typing, if any.
    pub(crate) narrowed: crate::combo::Narrowed,
    /// The chart being read out, and which of its points.
    pub(crate) chart_read: Option<(Id, usize)>,
    /// What tables keep between runs: their rows, the cell being edited in place.
    pub(crate) grids: crate::cells::Grids,
    /// The app's in-window notices (`notice`), each with its expiry time and an id it keeps
    /// while others come and go.
    pub(crate) notified: Vec<(String, Duration, u64)>,
    /// A screen reader's text selection request until the box has it: the box, the byte range,
    /// and whether a run passed waiting for focus to arrive.
    pub(crate) reader_selects: Option<(Id, [usize; 2], bool)>,
    pub(crate) tree: Tree,
    /// Everything layout reads this run, hashed as boxes are described; and that hash for the
    /// run last laid out. The same for scroll offsets, which move things without layout.
    pub(crate) layout_key: u64,
    laid_out_key: u64,
    pub(crate) offsets_key: u64,
    visible_boxes_key: u64,
    /// How much of the last run's text this run has said so far, and whether identically: while
    /// it does, nothing is written, only compared.
    pub(crate) text_said: usize,
    pub(crate) same_text: bool,
    /// Last run's boxes: kept only in debug builds, to check the hashes above.
    #[cfg(debug_assertions)]
    old_specs: Vec<Spec>,
    /// The window resized: everything is laid out whatever the app says.
    pub(crate) stale: bool,
    /// The open boxes, innermost last.
    pub(crate) open: Vec<Open>,
    /// The next box closes with its parent; the next box is a table row.
    pub(crate) join_next: bool,
    pub(crate) cells_next: bool,
    /// The page and what lies over it, in description order; their indices in stacking order,
    /// lowest first; and a number standing for that order as the visible boxes were last found.
    pub(crate) layers: Vec<Layer>,
    stack: Vec<u32>,
    stacked: u64,
    /// The panels, back to front.
    pub(crate) floats: Vec<Id>,
    /// The columns of the tables described so far.
    pub(crate) tracks: Vec<Track>,
    /// Boxes that scroll sideways with a scroll box without being in it (a table's headings):
    /// each one's id and the id of the box it follows.
    pub(crate) follows: Vec<(Id, Id)>,
    /// What parts read of the last layout, to compare with this one; and what they will read
    /// next time, by id.
    pub(crate) measures: Vec<Measure>,
    pub(crate) rooms: ById<[f32; 3]>,
    pub(crate) icons: Vec<Icon>,
    /// Gradient stops, one gradient after another: each colour with its offset.
    pub(crate) blends: Vec<(f32, Color)>,
    /// The app's shapes this run (kept between runs to reuse memory), and the pictures the app
    /// handed over.
    pub(crate) shapes: Vec<crate::pen::Inked>,
    pub(crate) shapes_used: usize,
    pub(crate) pictures: Slots<Stored>,
    /// The drawings the app handed over.
    pub(crate) drawings: Slots<crate::svg::ParsedDrawing>,
    /// The animations the app handed over.
    pub(crate) animations: Slots<crate::animation::LoadedAnimation>,
    /// How those are shown, once the app handed one over.
    pub(crate) shows: crate::paint::Shows,
    /// The meshes the app handed over, and this run's scenes.
    pub(crate) scenes: crate::scene::Scenes,
    /// This run's pan-and-zoom areas, and what each keeps between runs.
    pub(crate) pan_zoom_views: crate::pan_zoom::PanZoomViews,
    /// What rich text and documents keep between runs, once there are any.
    pub(crate) writings: crate::rich_text::Writings,
    /// Whether what is being described is enabled; disabled, it is paler and takes no input.
    pub(crate) enabled: bool,
    /// For a drag: where the pointer grabbed it, and the dragged value then.
    caught: (Point, [f32; 4]),
    /// The app's requests of the window: a new title; close; stay on top or stop; come to the
    /// front.
    title: Option<String>,
    pub(crate) quit: bool,
    on_top: Option<bool>,
    forward: bool,
    /// The window's own state: minimized; and the user's system preferences for how windows
    /// look and move.
    hidden: bool,
    pub(crate) preferences: crate::preferences::SystemPreferences,
    /// The window's further state and the app's requests: its title bar box, minimize,
    /// maximize, fullscreen.
    pub(crate) window_state: crate::frameless::WindowState,
    /// Whether a screen reader listens; the notes parts gave this run about their boxes, with
    /// their names (in one text); and the accessibility tree as of the last run, and its
    /// visible nodes once asked.
    pub(crate) listening: bool,
    /// What shows the window: the GPU or the CPU.
    #[cfg(feature = "gpu")]
    pub(crate) renderer: Renderer,
    /// Its bright boxes, the pictures' gain maps, and its screen (see `hdr`).
    #[cfg(feature = "hdr")]
    pub(crate) light: crate::hdr::Light,
    pub(crate) notes: Vec<Note>,
    pub(crate) noted: String,
    pub(crate) access_nodes: Vec<AccessNode>,
    pub(crate) visible_access_nodes: std::cell::OnceCell<Vec<AccessNode>>,
    /// The long-list rows described this run while a screen reader listens: each row's box, and
    /// its position and count, from 1.
    pub(crate) access_rows: Vec<(u32, [u32; 2])>,
    /// What screen readers ask of tables, and what the app told of their selections.
    pub(crate) table_reading: crate::accessibility::TableReading,
    /// The second windows, each its own interface. While one is described: the first window's
    /// interface (they swap places), which window this is, and whether the user asked to close it.
    pub(crate) seconds: Vec<Kept>,
    pub(crate) first: Option<Box<Ui>>,
    pub(crate) kept_at: usize,
    pub(crate) closing: bool,
    pub(crate) text: Box<dyn TextSystem>,
    pub(crate) clipboard: Box<dyn Clipboard>,
    pub(crate) scale: f32,
    size: Size,
    pub(crate) input: Input,
    /// The time the window gives; and when the interface wants to run again with nothing
    /// happening.
    pub(crate) now: Duration,
    pub(crate) wake: Option<Duration>,
    /// Current display refresh rate in Hz (default 60 Hz; updated by the platform when known).
    refresh_hz: f32,
    /// Hit-testing, visibility and scrolling, as of the last time anything moved.
    pub(crate) visible_boxes: VisibleBoxes,
    /// The focusable boxes in description order, which is Tab order: each one's layer, id and
    /// index. Then the same as of the last fully described run, which keys use; and for each of
    /// that run's layers, whether focus can enter it.
    pub(crate) reachable: Vec<(u32, Id, u32)>,
    reached: Vec<(u32, Id, u32)>,
    keyed: Vec<bool>,
    /// Cached index into `reached` for `stop_of`: O(1) while focus stays at the same stop.
    focus_slot: Cell<usize>,
    /// Found while describing: the scroll boxes, and the box being typed into.
    pub(crate) scrollers: Vec<u32>,
    pub(crate) typed_in: Option<u32>,
    /// The app draws the pointer itself ([`show_pointer`](Ui::show_pointer)), as of the last
    /// run: every move is something to show. And whether something follows the pointer.
    pub(crate) pointer_shown: bool,
    moves_wanted: bool,
    /// The box under the pointer, its layer, and since when (forgotten once pressed).
    pub(crate) hot: Id,
    pub(crate) hot_layer: Id,
    pub(crate) rested: Option<Duration>,
    /// The box the left button went down on, and where in it.
    pub(crate) active: Id,
    pub(crate) grab: Point,
    /// The last answer to "what is the user doing with this box".
    pub(crate) asked: Response,
    /// The focused box; whether to show the focus ring (focus came by key); whether it must
    /// still be scrolled into view.
    pub(crate) focus: Id,
    /// The [`Ui::keystroke_box`] currently recording a keybinding, or `0` when none is.
    pub(crate) recording_key: Id,
    pub(crate) focus_shown: bool,
    reveal: bool,
    /// A key counted once more in the next pass: an arrow that scrolled a box to find the next
    /// focus target, by then present. And the key a text box context menu row stands for.
    pub(crate) again_key: Option<(Key, Mods)>,
    /// The next box to get focus selects all its text.
    pub(crate) select_all: bool,
    /// The box that takes Tab as its own key while focused, and the one that takes Shift+Tab, as
    /// of the last run (0 for none): a code editor both (it indents with them), an animated
    /// drawing those that move between its elements. Elsewhere Tab moves focus.
    pub(crate) takes_tab: [Id; 2],
    /// The box focused when something covered it (a dialog, a menu): focus returns there once
    /// all of that is gone.
    covered_from: Id,
    /// A box a key scrolled by a page or to an end while focus was in it: its id, and where
    /// focus goes in it once it shows what it scrolled to.
    paged: Option<(Id, Paged)>,
    /// The innermost dialog described this pass, which an Escape nothing in it took closes; and
    /// the dialog such an Escape closes in the next pass.
    pub(crate) dialog_escape: Option<Id>,
    pub(crate) escaped: Option<Id>,
    /// The box focus reached with Shift+arrow: a selectable part takes that as a Shift-click
    /// ([`press_to_select`](Ui::press_to_select)).
    stretched_to: Id,
    /// The roving-tabindex boxes as described (as of the last run, between runs); and the one
    /// the arrows just moved to in a group where arrows select, which selects itself on finding
    /// focus came that way.
    pub(crate) rovers: Vec<Rover>,
    pub(crate) arrowed: Id,
    /// The window has keyboard focus.
    pub(crate) window_focused: bool,
    pub(crate) popups: Vec<Popup>,
    /// Popup trigger boxes described this pass: `(trigger_id, popup_id)`.
    pub(crate) popup_triggers: Vec<(Id, Id)>,
    /// The menu bar's buttons as described: id and place each.
    pub(crate) bar: Vec<(Id, Rect)>,
    pub(crate) scrolls: ById<[f32; 2]>,
    pub(crate) gutters: ById<Gutter>,
    /// Active `Ui::animate` tweens, kept behind a type-erased pointer so a program without
    /// animations carries no code to build or drop them.
    tweens: Option<Box<dyn std::any::Any>>,
    tweens_retain: Option<fn(&mut dyn std::any::Any)>,
    /// Active `Ui::spring` states, lazily initialized the same way as `tweens`.
    springs: Option<Box<dyn std::any::Any>>,
    springs_retain: Option<fn(&mut dyn std::any::Any)>,
    /// Active [`Ui::push_id`] scopes: `(open_depth, saved_id_seed, saved_children)`.
    pub(crate) id_scopes: Vec<(usize, u64, u32)>,
    /// The text being edited.
    pub(crate) edit: Edit,
    /// For the one non-text box being typed into: which box, and the typed text. And a scratch
    /// text the others format themselves into.
    pub(crate) entry: (Id, String),
    pub(crate) scratch: String,
    /// What the pointer drags from one box to another, and from which.
    pub(crate) dragging: Option<(Id, u64)>,
    /// What fingers and a pen are doing.
    pub(crate) touch: crate::touch::Touching,
    /// Dropped files: whether some are being dragged over the window, and those just dropped
    /// (until run end). And whether the app ever asked about either: only then does a window
    /// pay for accepting drops.
    pub(crate) files_over: bool,
    pub(crate) files: Vec<std::path::PathBuf>,
    pub(crate) takes_files: Cell<bool>,
    /// What else crosses the window's edge: drags out to other programs, and text dragged in.
    pub(crate) crossing: crate::drag_drop::Crossing,
    /// The text cursor's place in the window, while editing.
    pub(crate) ime_area: Option<Rect>,
    /// The open colour picker.
    pub(crate) picking: Picking,
    /// For a dock: each tab place's rectangle and the splitters between places (kept between
    /// runs only to reuse memory); the panel the pointer drags to another place, if any; and
    /// whether the last panel described is held by its title.
    pub(crate) docks: Vec<(usize, Rect)>,
    pub(crate) dock_bars: Vec<(usize, Rect, f32)>,
    pub(crate) dragged_panel: String,
    pub(crate) panel_held: bool,
    /// The words calendars and clocks are written in. Month and day names and AM/PM left in
    /// English are the system's while [`locale`](Ui::locale) is `None`.
    pub calendar_words: CalendarWords,
    /// The open calendar: whose, the month shown, and a range's first picked day.
    pub(crate) calendar_open: Shown,
    /// Each visible box's look this run, and what the last run left on screen: to find what to
    /// redraw.
    pub(crate) marks: Vec<(u64, Rect)>,
    pub(crate) shown: Vec<(u64, Rect)>,
    /// Cached `hash(&tree.strings[start..end])` for each visible text box from the last `mark`:
    /// reused while `tree.strings` and `visible_boxes` have not changed.
    text_hashes: Vec<(u32, u32, u64)>,
    text_hashes_ready: bool,
    pub(crate) dirty: Rect,
    /// The dirty regions, while nobody has drawn (or asked for) them; and their bounding
    /// rectangle.
    pub(crate) places: Vec<Rect>,
    pub(crate) around: Rect,
    /// The window's screen place, once its system said; and the user's screens as last reported
    /// (one list for every window).
    pub(crate) place: Option<WindowPlacement>,
    pub(crate) screens: Vec<crate::screens::Screen>,
    /// The app refused to close the window this run, and why.
    pub(crate) close_cancelled: Option<String>,
    /// Where a screen reader asked a slider to go, until the slider has it.
    pub(crate) reader_sets: Option<(Id, f32)>,
    /// What the app announced to screen readers this run.
    pub(crate) announced: Vec<String>,
    /// How much the next text box keeps clear at its left and right ends.
    pub(crate) edit_room: [f32; 2],
    /// What the app asked of scroll boxes and the next text box, until done; and what is kept
    /// of long lists with rows of varying height. (Boxed: so what every run touches keeps its
    /// layout.)
    pub(crate) asks: Box<crate::scroll::Asks>,
    /// The system file dialog: whether the host can show it; the request until taken; whether
    /// it is up; and its answer (a file or none) until a file dialog takes it.
    pub(crate) system_files: bool,
    pub(crate) file_ask: Option<FileDialogRequest>,
    pub(crate) file_asked: bool,
    pub(crate) file_answer: Option<Option<std::path::PathBuf>>,
    /// The visible boxes were found afresh this run: something moved.
    pub(crate) boxes_moved: bool,
    /// Something changed during the run that the boxes recorded so far do not show yet.
    pub(crate) again: bool,
    cursor: Cursor,
    masks: HashMap<(usize, [u32; 3]), Mask>,
    // Kept between runs only to reuse memory:
    counts: ById<i32>,
    clips: Vec<[i32; 4]>,
    stops: Vec<f32>,
    /// What see-through boxes keep: a `paint::Fading` behind a type-erased pointer, so a program
    /// with none has no code to drop one. (Made by the first.)
    pub(crate) fading: Option<Box<dyn std::any::Any>>,
    /// Per-frame token for caching `El::backdrop_blur` and `El::scale`/`El::rotate` across strips.
    blur_gen: u64,
    /// Monotonic counter incremented at the start of every description pass (`Ui::begin`).
    pub(crate) run_gen: u64,
    /// Native OS handle of the host window (Win32 `HWND`, X11 window ID, macOS `NSWindow*`).
    native_handle: Option<isize>,
    /// Scratch storage for cold per-box styles set on the `El` currently being built (flushed on
    /// `commit_extra` when `Spec::extra != 0`), keeping `El` and `Spec` zero-bloat.
    pub(crate) pending_radii: Corners,
    pub(crate) pending_border_sides: (Color, Insets),
    pub(crate) pending_shadow: Shadow,
    pub(crate) pending_transform: BoxTransform,
    /// Per-`Ui` lazy state for [`Ui::reorder_list`], [`Ui::devtools`], creative controls, and
    /// gamepad polling, link-stripped when unused.
    pub(crate) reorder_state: Option<Box<dyn std::any::Any>>,
    pub(crate) devtools_state: Option<Box<dyn std::any::Any>>,
    pub(crate) creative_state: Option<Box<dyn std::any::Any>>,
    pub(crate) gamepad_state: Option<Box<dyn std::any::Any>>,
    /// A box was hidden this run ([`El::hidden`](crate::El::hidden)): what keeps focus out of
    /// it, set by that box and reached no other way.
    pub(crate) hiding: Option<fn(&mut Ui)>,
    /// Flat subtree memoization cache ([`Ui::memo`]) and pointer position at the end of the last run.
    memo: crate::memo::MemoCache,
    prev_pointer: Option<Point>,
    /// Count of [`Ui::wake_after`] calls in the current pass, used by [`Ui::memo`] to detect timers.
    wake_calls: u32,
}

impl std::fmt::Debug for Ui {
    /// The window's size and scale, the box count of the last description, the focused box, how
    /// many second windows, and whether a screen reader listens: not the boxes themselves (see
    /// [`Ui::access_nodes`] for those).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (boxes, windows) = (self.tree.specs.len(), self.seconds.len());
        f.debug_struct("Ui")
            .field("size", &self.size)
            .field("scale", &self.scale)
            .field("boxes", &boxes)
            .field("focus", &self.focus)
            .field("windows", &windows)
            .field("listening", &self.listening)
            .finish_non_exhaustive()
    }
}

/// Creating and running an interface: what its host does, be it a library window, a test, or
/// the program's own renderer.
impl Ui {
    /// An interface drawing its text with `text` and copying to `clipboard`. (A window brings
    /// the system's; without one, [`BuiltInFont`](crate::text::BuiltInFont) and a
    /// [`LocalClipboard`](crate::LocalClipboard) do.)
    #[cfg_attr(not(feature = "translations"), allow(clippy::let_and_return))]
    pub fn new(text: Box<dyn TextSystem>, clipboard: Box<dyn Clipboard>) -> Self {
        const EDIT_WORDS: [&str; 7] = ["Cut", "Copy", "Paste", "Select all", "Add to dictionary", "Ignore", "Copy link"];
        const CODE_WORDS: [&str; 11] = ["Find", "Replace with", "Match case", "Whole word", "Replace", "Replace all", "Go to line", "of", "Next", "Previous", "Close"];
        const NUMBER_WORDS: [&str; 3] = ["Not a number", "At least", "At most"];
        let text = crate::bidi::ordered(crate::emoji::in_colour(text));
        let mut asks: Box<crate::scroll::Asks> = Default::default();
        asks.smooth.set_enabled(false);
        #[cfg_attr(not(feature = "translations"), allow(unused_mut))]
        let mut ui = Ui {
            theme: Theme::dark(),
            edit_words: EDIT_WORDS,
            frame_words: Default::default(),
            frame: Default::default(),
            search_word: "Search",
            code_words: CODE_WORDS,
            number_words: NUMBER_WORDS,
            locale: None,
            widget_words: Default::default(),
            narrowed: Default::default(),
            chart_read: None,
            grids: Default::default(),
            notified: Vec::new(),
            reader_selects: None,
            tree: Tree::default(),
            layout_key: 0,
            laid_out_key: 0,
            offsets_key: 0,
            visible_boxes_key: 0,
            text_said: 0,
            same_text: false,
            #[cfg(debug_assertions)]
            old_specs: Vec::new(),
            stale: true,
            open: Vec::new(),
            join_next: false,
            cells_next: false,
            layers: Vec::new(),
            stack: Vec::new(),
            stacked: 0,
            floats: Vec::new(),
            tracks: Vec::new(),
            follows: Vec::new(),
            measures: Vec::new(),
            rooms: ById::default(),
            icons: Vec::new(),
            blends: Vec::new(),
            shapes: Vec::new(),
            shapes_used: 0,
            pictures: Slots::default(),
            drawings: Slots::default(),
            animations: Slots::default(),
            shows: Default::default(),
            scenes: Default::default(),
            pan_zoom_views: Default::default(),
            writings: Default::default(),
            enabled: true,
            caught: (Point { x: 0.0, y: 0.0 }, [0.0; 4]),
            title: None,
            quit: false,
            on_top: None,
            forward: false,
            hidden: false,
            preferences: Default::default(),
            window_state: Default::default(),
            text,
            clipboard,
            scale: 1.0,
            size: Size::default(),
            input: Input::default(),
            now: Duration::ZERO,
            wake: None,
            refresh_hz: 60.0,
            visible_boxes: VisibleBoxes::default(),
            reachable: Vec::new(),
            reached: Vec::new(),
            keyed: Vec::new(),
            focus_slot: Cell::new(usize::MAX),
            scrollers: Vec::new(),
            typed_in: None,
            pointer_shown: false,
            moves_wanted: false,
            hot: 0,
            hot_layer: 0,
            rested: None,
            active: 0,
            grab: Point::default(),
            asked: Response::default(),
            focus: 0,
            recording_key: 0,
            focus_shown: false,
            reveal: false,
            again_key: None,
            select_all: false,
            takes_tab: [0; 2],
            covered_from: 0,
            paged: None,
            stretched_to: 0,
            rovers: Vec::new(),
            arrowed: 0,
            dialog_escape: None,
            escaped: None,
            window_focused: true,
            popups: Vec::new(),
            popup_triggers: Vec::new(),
            bar: Vec::new(),
            scrolls: ById::default(),
            gutters: ById::default(),
            tweens: None,
            tweens_retain: None,
            springs: None,
            springs_retain: None,
            id_scopes: Vec::new(),
            edit: Edit::default(),
            entry: (0, String::new()),
            scratch: String::new(),
            dragging: None,
            touch: Default::default(),
            files_over: false,
            takes_files: Cell::new(false),
            files: Vec::new(),
            crossing: Default::default(),
            ime_area: None,
            picking: Picking::default(),
            docks: Vec::new(),
            dock_bars: Vec::new(),
            dragged_panel: String::new(),
            panel_held: false,
            calendar_words: CalendarWords::default(),
            calendar_open: Shown::default(),
            listening: false,
            #[cfg(feature = "gpu")]
            renderer: Renderer::Cpu,
            #[cfg(feature = "hdr")]
            light: Default::default(),
            notes: Vec::new(),
            noted: String::new(),
            access_nodes: Vec::new(),
            visible_access_nodes: Default::default(),
            access_rows: Vec::new(),
            table_reading: Default::default(),
            seconds: Vec::new(),
            first: None,
            kept_at: 0,
            closing: false,
            marks: Vec::new(),
            shown: Vec::new(),
            text_hashes: Vec::new(),
            text_hashes_ready: false,
            dirty: Rect::EMPTY,
            places: Vec::new(),
            around: Rect::EMPTY,
            place: None,
            screens: Vec::new(),
            close_cancelled: None,
            reader_sets: None,
            announced: Vec::new(),
            edit_room: [0.0; 2],
            asks,
            system_files: false,
            file_ask: None,
            file_asked: false,
            file_answer: None,
            boxes_moved: true,
            again: false,
            cursor: Cursor::Arrow,
            masks: HashMap::new(),
            counts: ById::default(),
            clips: Vec::new(),
            fading: None,
            blur_gen: 0,
            run_gen: 0,
            native_handle: None,
            pending_radii: Corners::default(),
            pending_border_sides: (Color::NONE, Insets::ZERO),
            pending_shadow: Shadow::default(),
            pending_transform: BoxTransform::default(),
            reorder_state: None,
            devtools_state: None,
            creative_state: None,
            gamepad_state: None,
            hiding: None,
            memo: crate::memo::MemoCache::default(),
            prev_pointer: None,
            wake_calls: 0,
            stops: Vec::new(),
        };
        // (With the feature `translations`: the user's language.)
        #[cfg(feature = "translations")]
        ui.translate_for_the_user();
        ui
    }

    // ---- for the code that runs the window ----

    /// The window's size in units, and its pixels per unit.
    pub fn resize(&mut self, size: Size, scale: f32) {
        if (size, scale) == (self.size, self.scale) {
            return;
        }
        (self.size, self.scale, self.stale) = (size, scale, true);
        self.masks.clear();
        self.marks.clear(); // nothing counts as on screen: everything is redrawn
    }
    /// The window's client size, in units.
    pub fn size(&self) -> Size {
        self.size
    }
    /// For the window code: the window's screen place now. Says whether that is news (then the
    /// interface should run, for the app to hear).
    pub fn set_window_placement(&mut self, place: WindowPlacement) -> bool {
        self.place.replace(place) != Some(place)
    }
    /// This window's place and size as the user left it: for an app to keep when it closes and
    /// reopen its window with ([`Window::with_placement`](crate::Window::with_placement)).
    /// Nothing where the system has not said.
    pub fn window_placement(&self) -> Option<WindowPlacement> {
        self.place
    }
    /// The host window's native OS handle when backed by one: `HWND` on Windows, X11 window ID
    /// on X11, `NSWindow*` on macOS; `None` on Wayland, the web, or a headless [`Surface`](crate::Surface).
    #[must_use]
    pub fn native_window_handle(&self) -> Option<isize> {
        self.native_handle
    }
    /// Sets the native OS handle reported by [`native_window_handle`](Self::native_window_handle)
    /// (called automatically by built-in window hosts, and available to custom hosts).
    pub fn set_native_window_handle(&mut self, handle: Option<isize>) {
        self.native_handle = handle.filter(|&h| h != 0);
    }
    /// Pixels per unit in this window.
    #[doc(alias("dpi"))]
    pub fn scale(&self) -> f32 {
        self.scale
    }
    /// What shows this window's pixels: [`Renderer::Cpu`] or the GPU path, as
    /// [`Renderer::Direct3D11`], never `Auto` or `Gpu`. The CPU until the GPU's device is made,
    /// after a lost one that can't be made again, and in a [`Surface`](crate::Surface). The
    /// pixels are the same either way.
    pub fn renderer(&self) -> Renderer {
        #[cfg(feature = "gpu")]
        return self.renderer;
        #[cfg(not(feature = "gpu"))]
        Renderer::Cpu
    }
    /// The cursor shape now, as the boxes under the pointer asked.
    pub fn cursor(&self) -> Cursor {
        self.cursor
    }
    /// The title the app asked for, once.
    pub fn take_title(&mut self) -> Option<String> {
        self.title.take()
    }
    /// The app asked to close the window.
    pub fn quitting(&self) -> bool {
        self.quit
    }
    /// Whether the app asked to stay on top of other programs' windows, or stop, once.
    pub fn take_on_top(&mut self) -> Option<bool> {
        self.on_top.take()
    }
    /// Whether the app asked to come to the front, once.
    pub fn take_bring_to_front(&mut self) -> bool {
        std::mem::take(&mut self.forward)
    }

    /// The text cursor's place while editing, if any: where the system's CJK input method
    /// window belongs.
    pub fn ime_area(&self) -> Option<Rect> {
        self.ime_area
    }
    /// Whether typed text must not be seen (a password). A window keeps input methods out
    /// meanwhile: they would show it in their own window and offer it again later.
    pub fn password_focused(&self) -> bool {
        self.ime_area.is_some() && self.edit.secret
    }
    /// Whether code is being typed (a code editor). Android's window tells its input methods:
    /// they offer no suggestions and make no capitals there.
    pub fn code_focused(&self) -> bool {
        self.ime_area.is_some() && self.edit.code
    }

    /// For a program sharing the pointer with the interface (a game under an overlay, another
    /// program's window a DLL draws into): whether the pointer is the interface's now. It is
    /// while over a box that senses it or is filled, while a box is held or something dragged,
    /// and while a menu or dialog is open. Over a see-through page, and bare text on it, it is
    /// not.
    ///
    /// Such a program passes the interface every pointer event, runs it, then asks this: a
    /// press the interface does not want is the program's (and has by then taken focus from the
    /// interface, as a press beside its boxes does).
    pub fn wants_pointer(&self) -> bool {
        // Asked while describing, the last layout's boxes may not all be there yet: a missing
        // one counts as unfilled.
        let filled = |at: u32| {
            let shows = |spec: &Spec| {
                !spec.fill.is_none() || matches!(spec.content, Content::Gradient { .. } | Content::Stripes { .. } | Content::Picture { .. } | Content::Animation { .. } | Content::Scene { .. })
            };
            self.tree.specs.get(at as usize).is_some_and(shows)
        };
        let over = |pointer: Point| self.visible_boxes.boxes.iter().any(|seen| !seen.leaving && seen.area.contains(pointer) && filled(seen.at));
        self.active != 0 || self.hot != 0 || self.dragging.is_some() || self.input.pointer.is_some_and(over)
    }
    /// The same for the keyboard: the interface's while one of its boxes has focus, and while a
    /// menu or dialog (which keep it) is open.
    pub fn wants_keyboard(&self) -> bool {
        self.focus != 0 || self.layers.iter().any(|layer| layer.keys)
    }

    /// Tells the interface the time, by any monotonic clock. It never reads a clock itself, so
    /// its behaviour can be replayed exactly.
    pub fn set_time(&mut self, now: Duration) {
        self.now = now;
    }
    /// How long until the interface wants to run with nothing happening: a cursor blink, a due
    /// tooltip, an animation.
    #[doc(alias("timer"))]
    pub fn wake_in(&self) -> Option<Duration> {
        self.wake.map(|at| at.saturating_sub(self.now))
    }

    /// Takes in a user input event. Says whether the interface must run again for it (a pointer
    /// moving over nothing new changes nothing).
    #[inline]
    pub fn event(&mut self, event: Event) -> bool {
        // Pointer moves are the hottest event and leave `frame.alone` unchanged: handle them
        // inline without spilling `Event` or touching the rest of the match.
        if let Event::Move(p) = event {
            (self.input.pointer, self.input.moved) = (Some(p), true);
            // While something is held, the box under the pointer is found after the run: the
            // held thing may move with the pointer. (And under an open menu-bar menu the
            // pointer opens the others just by entering them: there every move counts.)
            return self.active != 0 || self.find_hot_at(p) || self.pointer_shown || self.moves_wanted || self.popups.first().is_some_and(|popup| popup.bar);
        }
        self.handle_event(event)
    }

    /// Handles every input event besides `Event::Move`.
    #[inline(never)]
    fn handle_event(&mut self, event: Event) -> bool {
        // Alt released with nothing done meanwhile focuses the menu bar.
        self.frame.alone &= matches!(event, Event::Leave | Event::ModifiersChanged(_) | Event::KeyUp(_));
        match event {
            Event::Move(_) => unreachable!(),
            // While something is held, the pointer leaving counts too: a drag out of the window
            // leaves then.
            Event::Leave => {
                self.input.pointer = None;
                return self.active != 0 || self.find_hot() || self.pointer_shown;
            }
            Event::Press(button, mods) => self.press_button(button, mods),
            Event::Release(button) => (self.input.down[button as usize], self.input.released[button as usize]) = (false, true),
            Event::Wheel(dx, dy) => self.input.wheel = [self.input.wheel[0] + dx, self.input.wheel[1] + dy],
            Event::Key(Key::Tab, mods) if !mods.ctrl && !mods.alt && (self.focus == 0 || self.takes_tab[mods.shift as usize] != self.focus) && !self.grids.keeps_tab(self.focus) => {
                self.move_focus(!mods.shift)
            }
            Event::Key(key, mods) => {
                // A held key keeps reporting presses: it is held once.
                self.input.held.retain(|held| !same_key(*held, key));
                self.input.held.push(key);
                self.input.strokes.push(Stroke::Key(key, mods));
            }
            // A key release is news only to whoever asks whether it is held.
            Event::KeyUp(key) => {
                self.input.held.retain(|held| !same_key(*held, key));
                return self.input.held_asked;
            }
            Event::Text(text) => self.input.strokes.push(Stroke::Text(text)),
            // Key releases while another window has focus are not reported.
            Event::Focused(on) => {
                self.window_focused = on;
                self.input.held.retain(|_| on);
            }
            Event::Minimized(hidden) => self.hidden = hidden,
            Event::FilesHovered(over) => self.files_over = over,
            Event::FilesDropped(files) => (self.files, self.files_over) = (files, false),
            Event::TextHovered(over) => self.crossing.text_over = over,
            Event::TextDropped(text) => (self.crossing.text, self.crossing.text_over) = (Some(text), false),
            Event::ModifiersChanged(held) => {
                let was = self.frame.held;
                return self.hold(held) || (self.recording_key != 0 && held != was);
            }
            Event::Zoom(by) => return self.zoomed(by),
            Event::Touch(touch) => return self.touched(touch),
            Event::Stylus(stylus) => return self.stylus_near(stylus),
        }
        true
    }

    /// A mouse button went down: counts the click streak and moves focus.
    fn press_button(&mut self, button: Button, mods: Mods) {
        let (input, finger) = (&mut self.input, self.touch.finger_pressed());
        (input.down[button as usize], input.pressed[button as usize], input.mods) = (true, true, mods);
        self.rested = None; // a tooltip does not come back over what was just pressed
        if button != Button::Left {
            return;
        }
        let at = input.pointer.unwrap_or_default();
        let (when, last) = input.last_press;
        // A finger lands less precisely than a pointer.
        let near = if finger { crate::touch::TAP_NEAR } else { 4.0 };
        let follows = self.now > when && self.now - when < DOUBLE_CLICK && (at.x - last.x).abs() < near && (at.y - last.y).abs() < near;
        input.clicks = if follows { input.clicks % 3 + 1 } else { 1 };
        input.last_press = (self.now, at);
        // Focus goes to the pressed box, or leaves the focused one. (A scroll bar is not a box:
        // dragging one moves nothing else.)
        if self.hot == 0 || self.visible_boxes.rects.contains_key(&self.hot) {
            (self.focus, self.focus_shown) = (if self.stop_of(self.hot).is_some() { self.hot } else { 0 }, false);
        }
    }

    /// Which box is under the pointer at `p`? Fast path when `p` stays inside the cached safe
    /// box and `hot` matches it; otherwise updates from `VisibleBoxes::hit_at`.
    #[inline(always)]
    fn find_hot_at(&mut self, p: Point) -> bool {
        if self.visible_boxes.in_hot_safe(p) && self.hot == self.visible_boxes.hot_id() {
            return false;
        }
        self.find_hot_slow(p)
    }

    #[inline(never)]
    fn find_hot_slow(&mut self, p: Point) -> bool {
        let (hot, layer) = self.visible_boxes.hit_at(p);
        self.hot_layer = layer;
        let changed = std::mem::replace(&mut self.hot, hot) != hot;
        if changed {
            self.rested = Some(self.now);
        }
        changed
    }

    /// Which box is under the pointer? Says whether that changed. (Always inlined: it is all a
    /// pointer move over nothing new costs, which must not depend on what a build decides.)
    #[inline(always)]
    pub(crate) fn find_hot(&mut self) -> bool {
        if let Some(p) = self.input.pointer {
            return self.find_hot_at(p);
        }
        self.hot_layer = 0;
        let changed = std::mem::replace(&mut self.hot, 0) != 0;
        if changed {
            self.rested = Some(self.now);
        }
        changed
    }

    /// Runs the app's description of the window and works out what follows. Gives back the part
    /// of the window that now differs from what was last drawn.
    ///
    /// # Panics
    ///
    /// In a debug build, where the description left a box open: the message names each such box
    /// and the line of the app that opened it. (A release build closes them itself.)
    pub fn run(&mut self, build: &mut dyn FnMut(&mut Ui)) -> Rect {
        // What the last run ended with is what is on screen now.
        std::mem::swap(&mut self.marks, &mut self.shown);
        self.boxes_moved = false;
        self.announced.clear();
        if !self.seconds.is_empty() {
            self.start_windows();
        }
        if self.rooms.len() + self.gutters.len() > 4096 {
            self.rooms.clear(); // kept small: forgetting only costs one more run
            self.gutters.clear();
        }
        // A click can change what the app shows, and the run that sees it recorded some boxes
        // before knowing. So such a run is done once more, and only the last pass counts.
        self.touch_time();
        let mut settled = false;
        for _ in 0..GOES {
            self.begin();
            if !self.seconds.is_empty() {
                self.expect_windows();
            }
            build(self);
            // A second window the app forgot to close ends here.
            while self.first.is_some() {
                self.end_window();
            }
            self.show_after();
            self.settle();
            // Once nothing else asks for another pass, everything is where it stays: if
            // something else is now under the pointer, it may show that.
            if !self.again && !self.find_hot() && (self.seconds.is_empty() || !self.windows_stirred()) {
                settled = true;
                break;
            }
        }
        // All passes used and the last still asked for another: what shows is not final, and
        // the window should run again at once.
        if !settled {
            self.wake = Some(self.now);
        }
        // What screen readers are told, while one listens, once the window has settled: in this
        // window and its second windows. (See `accessibility::UPDATE_ACCESS_NODES`.)
        if let Some(hear) = crate::accessibility::UPDATE_ACCESS_NODES.get().filter(|_| self.listening).copied() {
            hear(self);
            self.each_window(hear);
        }
        // A select-all no text box took in a settled run is dropped; so is an animation nothing
        // asked for.
        self.select_all &= !settled;
        // (Which way Tab moved focus holds through all the run's passes: focus the app moved in
        // one reaches a box described before the move, in the next.)
        (self.stretched_to, self.arrowed, self.input.tabbed) = (0, 0, None);
        if let (Some(tweens), Some(retain)) = (&mut self.tweens, self.tweens_retain) {
            retain(tweens.as_mut());
        }
        if let (Some(springs), Some(retain)) = (&mut self.springs, self.springs_retain) {
            retain(springs.as_mut());
        }
        // Requests for a box never described in the run are dropped.
        self.asks.settled();
        self.find_changes();
        self.scenes.settle();
        if !self.seconds.is_empty() {
            self.finish_windows();
        }
        self.forget_answer();
        self.finish_memo();
        if !self.seconds.is_empty() {
            self.each_window(Ui::forget_answer);
            self.each_window(Ui::finish_memo);
        }
        // A request for a slider no longer there is dropped.
        self.reader_sets = None;
        std::mem::replace(&mut self.dirty, Rect::EMPTY)
    }

    /// Before the app describes the window: last run's boxes are set aside for comparison, and
    /// the page is opened.
    pub(crate) fn begin(&mut self) {
        self.run_gen = self.run_gen.wrapping_add(1);
        #[cfg(debug_assertions)]
        std::mem::swap(&mut self.tree.specs, &mut self.old_specs);
        self.tree.clear();
        self.text_said = 0;
        // Last run's answer is not this run's.
        self.asked = Response::default();
        self.layers.clear();
        self.scenes.begin();
        self.icons.clear();
        self.blends.clear();
        #[cfg(feature = "hdr")]
        self.light.bright.clear();
        self.notes.clear();
        self.access_rows.clear();
        self.table_reading.told.clear();
        self.noted.clear();
        self.reachable.clear();
        self.rovers.clear();
        self.scrollers.clear();
        self.tracks.clear();
        self.follows.clear();
        self.measures.clear();
        self.touch.dragged.clear();
        self.touch.zooms.clear();
        #[cfg(any(target_os = "ios", target_family = "wasm"))]
        self.crossing.offers.clear();
        if self.input.pressed[0] && !self.popups.is_empty() {
            self.switch_popup_on_press();
        }
        self.bar.clear();
        self.popup_triggers.clear();
        self.id_scopes.clear();
        self.asks.begin();
        (self.shapes_used, self.enabled, self.join_next, self.cells_next, self.pointer_shown, self.moves_wanted, self.hiding) = (0, true, false, false, false, false, None);
        self.input.held_asked = false;
        (self.again, self.cursor, self.wake, self.wake_calls, self.window_state.title_bar, self.window_state.maximize_button, self.takes_tab) = (false, Cursor::Arrow, None, 0, 0, 0, [0; 2]);
        // A screen reader's selection request goes into the text box once it has focus: now, or
        // after the one run that moves focus there.
        match self.reader_selects.take() {
            Some((id, [from, to], _)) if self.edit.id == id => (self.edit.anchor, self.edit.cursor, self.edit.reveal) = (from, to, true),
            Some((id, ends, false)) => (self.reader_selects, self.again) = (Some((id, ends, true)), true),
            _ => {}
        }
        (self.layout_key, self.same_text, self.typed_in) = (0, true, None);
        // The page scrolls vertically where its content is taller than the window (see
        // `Tree::scrolls`): scrolled as far as it was, keeping its scroll bar's track free
        // while it has one.
        let offset = if self.scrolls.is_empty() { [0.0; 2] } else { self.scrolls.get(&PAGE_ID).copied().unwrap_or_default() };
        let strip = !self.gutters.is_empty() && self.gutters.get(&PAGE_ID).is_some_and(|gutter| gutter.reserved);
        self.offsets_key = (offset[0].to_bits() as u64) << 32 | offset[1].to_bits() as u64;
        let frame = Frame { across: Align::Spread, reserve_gutter: strip, ..Default::default() };
        self.root(Spec { id: PAGE_ID, fill: self.theme.bg, frame, offset, ..Default::default() }, Anchor::Middle, false);
        self.layers[0].height = 0;
        self.scrollers.push(0);
    }

    /// Starts a layer: a root box as large as the window, holding what is described next.
    #[cfg_attr(debug_assertions, track_caller)]
    fn root(&mut self, spec: Spec, anchor: Anchor, blocks: bool) {
        let (at, layer) = (self.tree.specs.len() as u32, self.layers.len() as u32);
        self.layout_key = fold(self.layout_key, spec.frame.sum());
        let id_seed = fold(crate::el::ID_INIT, spec.id);
        self.tree.specs.push(spec);
        self.layers.push(Layer { root: at, anchor, blocks, keys: blocks, depth: 0, height: OVER | layer as u64, rank: 0 });
        #[cfg(debug_assertions)]
        let opened = std::panic::Location::caller();
        self.open.push(Open {
            at,
            children: 0,
            id_seed,
            with_parent: false,
            layer,
            columns: [NONE; 2],
            cells: false,
            row: 0.0,
            count: 0,
            #[cfg(debug_assertions)]
            opened,
        });
    }

    /// Panics, naming each box opened this run and never closed, with the app line that opened
    /// it. (A box a part puts under its own, as a menu lies on its own layer, closes with it
    /// and is not named.)
    #[cfg(debug_assertions)]
    #[cold]
    fn never_closed(&self) -> ! {
        let open = self.open.get(1..).unwrap_or_default();
        let joined = |at: usize| open.get(at + 1).is_some_and(|next| next.with_parent);
        let named: Vec<String> = (0..open.len()).filter(|at| !joined(*at)).map(|at| self.named_open(&open[at])).collect();
        let count = if named.len() == 1 { "A box was".to_string() } else { format!("{} boxes were", named.len()) };
        panic!("{count} opened and never closed: {}. Every box that is opened is closed with `ui.close()` before the run ends.", named.join(", "));
    }
    /// An open box as the app knows it: "the row opened at src/main.rs:5:5".
    #[cfg(debug_assertions)]
    fn named_open(&self, open: &Open) -> String {
        let kind = match self.tree.specs[open.at as usize].frame.flow {
            Flow::Row => "row",
            Flow::Column => "column",
            Flow::Stack => "box of layers",
            Flow::Grid(_) => "grid",
            Flow::Wrap => "wrapping row",
        };
        format!("the {kind} opened at {}", open.opened)
    }

    /// After the app described the window: lays it out if needed, and takes in what follows
    /// from where everything is.
    pub(crate) fn settle(&mut self) {
        #[cfg(debug_assertions)]
        if self.open.len() != 1 {
            self.never_closed();
        }
        debug_assert!(self.id_scopes.is_empty(), "ui.push_id() was called without a matching ui.pop_id() before the run ended");
        // A pan-and-zoom area's content is seen at its zoom: see `pan_zoom`.
        if let Some(settle) = self.pan_zoom_views.settle {
            settle(self);
        }
        // And what rich text and documents keep is dropped where not described.
        if let Some(settle) = self.writings.settle {
            settle(self);
        }
        // The page was started before the app said anything: it takes the colour of the theme
        // the app has set by now.
        if let Some(page) = self.tree.specs.first_mut() {
            page.fill = self.theme.bg;
        }
        if !self.popups.is_empty() {
            self.walk_bar();
        }
        self.lay_out_boxes();
        self.memo.update_rects(&self.tree);
        self.reach_keyboard();
        if self.recording_key != 0 && self.focus != self.recording_key {
            self.recording_key = 0;
        }
        self.mark();
        self.ime_area = None;
        if self.typed_in.is_some() {
            self.place_cursor();
        }
        // And misspelled words in boxes that asked for checking: see `spell`.
        if let Some(hooks) = self.asks.spelling.hooks() {
            (hooks.settle)(self);
        }
        if let Some(bring) = self.asks.bring {
            bring(self);
        }
        // Vertical text notes where its boxes lie, and places a vertical text box's cursor.
        if let Some(vertical) = crate::vertical_paragraph::VERTICAL.get() {
            (vertical.settle)(self);
        }
        // With every mark made: what see-through boxes' layers depend on (see `paint::Fading`).
        if let Some(fades) = self.shows.fade {
            (fades.key)(self);
        }
        if self.shows.backdrop_blur.is_some() || self.shows.transform.is_some() {
            static NEXT_BLUR_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            self.blur_gen = NEXT_BLUR_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        self.scroll();
        // An Escape nothing in the innermost dialog took closes it, in the next pass.
        if let Some(dialog) = self.dialog_escape.take().filter(|_| self.key(Key::Escape, Mods::NONE)) {
            (self.escaped, self.again) = (Some(dialog), true);
        }
        self.forget_handled_input();
        self.touch_settled();
    }

    /// Closes the open boxes, lays them out where what they ask of layout changed, and finds
    /// the visible boxes afresh where anything moved.
    fn lay_out_boxes(&mut self) {
        let boxes = self.tree.specs.len();
        for open in self.open.drain(..) {
            self.tree.specs[open.at as usize].end = boxes as u32;
        }
        // Text the last run said and this one did not is dropped.
        let said_all = self.text_said == self.tree.strings.len();
        self.tree.strings.truncate(self.text_said);
        let same_strings = self.same_text && said_all;
        let same = same_strings && self.layout_key == self.laid_out_key;
        #[cfg(debug_assertions)]
        assert!(!same || self.frames_unchanged(), "the number that stands for the layout missed a change");
        // The resize flag is cleared either way: a layout done for what was said covers it too,
        // and is not repeated next run.
        let relaid = std::mem::take(&mut self.stale) | !same;
        let scrolled = std::mem::replace(&mut self.visible_boxes_key, self.offsets_key) != self.offsets_key;
        self.laid_out_key = self.layout_key;
        if relaid {
            self.relayout();
        }
        // Only when something moved does the pointer have new places to reach.
        let restacked = self.stack_layers();
        let took = (self.layers.len() > 1 && self.place_layers()) || relaid || scrolled || restacked;
        if !same_strings || took {
            self.text_hashes_ready = false;
        }
        if took {
            self.boxes_moved = true;
            let Ui { visible_boxes, tree, layers, stack, .. } = self;
            // A layer keeping the pointer to itself that is no popup is a dialog.
            visible_boxes.take(tree, stack.iter().map(|at| &layers[*at as usize]).map(|layer| (layer.root, layer.blocks, layer.blocks && layer.depth == 0, layer.height)));
        }
    }

    /// Runs layout when what boxes ask of it changed, then checks measured rooms. Kept out of
    /// `settle` so steady-state runs stay compact in instruction cache.
    #[inline(never)]
    fn relayout(&mut self) {
        let roots = self.layers.iter().map(|layer| layer.root);
        self.tree.layout(roots, [self.size.w, self.size.h], self.text.as_mut(), self.scale);
        if !self.measures.is_empty() {
            self.measure();
        }
        if let Some(measured) = self.asks.measured {
            measured(self);
        }
    }

    /// What happened once has now been seen once: presses, releases, the wheel, keys, dropped
    /// files. What was dragged and dropped over nothing is put down: the app hears in one more
    /// pass.
    fn forget_handled_input(&mut self) {
        let input = &mut self.input;
        (input.pressed, input.released, input.wheel, input.moved) = ([false; 5], [false; 5], [0.0; 2], false);
        input.strokes.clear();
        input.strokes.extend(self.again_key.take().map(|(key, mods)| Stroke::Key(key, mods)));
        self.files.clear();
        self.crossing.settle(input.down[0]);
        if !input.down[0] {
            (self.active, self.again) = (0, self.again || self.dragging.take().is_some());
        }
    }

    /// Whether every box asks of layout what it asked last run, compared box by box: the slow,
    /// certain way the hashes are checked against in debug builds.
    #[cfg(debug_assertions)]
    fn frames_unchanged(&self) -> bool {
        // (A frame holding NaN is unequal even to itself: compare it by its parts, as the hash
        // does.)
        let frames = |new: &Frame, old: &Frame| if crate::layout::holds_nan(new) { new.parent == old.parent && new.sum() == old.sum() } else { new == old };
        let same = |(new, old): (&Spec, &Spec)| frames(&new.frame, &old.frame) && new.content.shape_key() == old.content.shape_key();
        self.tree.specs.len() == self.old_specs.len() && self.tree.specs.iter().zip(&self.old_specs).all(same)
    }

    /// While a menu-bar menu is open, Left and Right that nothing in it used open the menu
    /// before or after.
    #[cold]
    fn walk_bar(&mut self) {
        let Some(open) = self.popups.first().copied().filter(|popup| popup.bar) else { return };
        let step = self.key(Key::Right, Mods::NONE) as i32 - self.key(Key::Left, Mods::NONE) as i32;
        let Some(at) = self.bar.iter().position(|(id, _)| *id == open.id).filter(|_| step != 0) else { return };
        let (id, anchor) = self.bar[(at as i32 + step).rem_euclid(self.bar.len() as i32) as usize];
        self.popups.clear();
        // (Escape then gives focus back to this menu's button, not the first's.)
        self.popups.push(Popup { id, anchor, back: id, hover_opened: false, backdrop: 0, ..open });
        self.again = true;
    }

    /// Compares what parts read of the last layout with this one. A part that read something
    /// else gets the app's description run once more.
    #[cold]
    fn measure(&mut self) {
        for i in 0..self.measures.len() {
            let Measure { at, within, id, read } = self.measures[i];
            let (mut top, mut up) = (0.0, at);
            while up != within && up != NONE {
                (top, up) = (top + self.tree.places[up as usize].pos[1], self.tree.specs[up as usize].frame.parent);
            }
            let (frame, pad) = (&self.tree.specs[within as usize].frame, if at == within { 0.0 } else { self.tree.specs[within as usize].frame.pad.top });
            // (The height includes the strip of a horizontal scroll bar. Whether there is one
            // follows from what the parts say; a part that ignored it would be described again
            // each time it came or went.) (Where no box around it scrolls vertically, no more
            // of it shows than the window: a list grown to hold every row still shows only a
            // window's worth, and only those rows are asked for.)
            let mut around = frame.parent;
            while around != NONE && !self.tree.specs[around as usize].frame.scroll[1] {
                around = self.tree.specs[around as usize].frame.parent;
            }
            let shows = if around == NONE { self.size.h } else { f32::INFINITY };
            let now = [self.tree.available(within, 0), (self.tree.places[within as usize].dim[1] - frame.pad.vertical()).min(shows), top - pad];
            if now != read {
                self.rooms.insert(id, now);
                self.again = true;
            }
        }
    }

    /// Orders the layers lowest first: the page, the panels back to front, then the rest in
    /// description order. Says whether that differs from the order the visible boxes were last
    /// found in.
    fn stack_layers(&mut self) -> bool {
        let Ui { layers, stack, tree, floats, .. } = self;
        if !floats.is_empty() {
            floats.retain(|id| layers.iter().any(|layer| tree.specs[layer.root as usize].id == *id));
        }
        stack.clear();
        stack.extend(0..layers.len() as u32);
        // Sorted by height with an insertion sort over few layers: the standard sort would add
        // several kilobytes to the program.
        for at in 1..stack.len() {
            let mut back = at;
            while back > 0 && layers[stack[back - 1] as usize].height > layers[stack[back] as usize].height {
                stack.swap(back - 1, back);
                back -= 1;
            }
        }
        let mut order = 0;
        for (rank, at) in stack.iter().enumerate() {
            layers[*at as usize].rank = rank as u32;
            order = fold(order, tree.specs[layers[*at as usize].root as usize].id);
        }
        std::mem::replace(&mut self.stacked, order) != order
    }

    /// Places what floats over the page: against a box, or at a corner. Says whether any of it
    /// moved.
    #[cold]
    fn place_layers(&mut self) -> bool {
        let mut moved = false;
        for layer in &self.layers {
            if matches!(layer.anchor, Anchor::Middle) {
                continue;
            }
            let Some(child) = self.tree.children(layer.root).next() else { continue };
            let place = &mut self.tree.places[child as usize];
            let Some(to) = layer.anchor.corner(place.dim, self.size) else { continue };
            (moved, place.pos) = (moved || place.pos != to, to);
        }
        moved
    }

    /// Keeps focus out of hidden boxes and boxes inside them (see
    /// [`El::hidden`](crate::El::hidden)), taking it off one that has it.
    pub(crate) fn keep_from_hidden(&mut self) {
        let tree = &self.tree;
        let hidden = |mut at: u32| loop {
            match tree.specs.get(at as usize) {
                Some(spec) if spec.fade == 255 => break true,
                Some(spec) => at = spec.frame.parent,
                None => break false,
            }
        };
        let lost = self.reached.iter().any(|(_, id, at)| *id == self.focus && hidden(*at));
        self.reached.retain(|(_, _, at)| !hidden(*at));
        if lost {
            self.focus = 0;
        }
    }

    /// Which boxes focus can reach: those in the topmost layer that keeps the keyboard, and in
    /// what lies over it. And whether the focused box is still among them.
    fn reach_keyboard(&mut self) {
        // What was described this run is what keys go by from here on, less what is hidden.
        std::mem::swap(&mut self.reachable, &mut self.reached);
        if let Some(hide) = self.hiding {
            hide(self);
        }
        let Ui { keyed, layers, .. } = self;
        let (mut top, mut covered) = (0, false);
        for layer in layers.iter() {
            if layer.keys {
                (top, covered) = (top.max(layer.rank), true);
            }
        }
        keyed.clear();
        keyed.extend(layers.iter().map(|layer| layer.rank >= top));
        if !self.input.strokes.is_empty() {
            self.step_focus();
        }
        if self.paged.is_some() {
            self.go_paged();
        }
        // Back to the box focused before something covered it, once all of that is gone, unless
        // focus went elsewhere meanwhile.
        if !covered && self.focus == 0 && self.covered_from != 0 {
            (self.focus, self.covered_from, self.again) = (self.covered_from, 0, true);
            return;
        }
        if self.focus == 0 {
            return;
        }
        let on = self.stop_of(self.focus);
        if on.is_some() && !covered {
            self.covered_from = 0;
        }
        match on {
            Some(at) if std::mem::take(&mut self.reveal) => self.show(at, self.tree.rect_of(at)),
            // The focused box is gone or covered. (Not judged in a repeated pass: a menu that
            // just closed and gave focus back still lies over its opener in this one.) Covered,
            // focus goes to the first box in what covers it; gone, back to where it was before
            // something covered it, if anything did.
            None if self.focus != 0 && !self.again => {
                let first = self.stops().next().map_or(0, |(id, _)| id);
                let back = if covered { first } else { std::mem::take(&mut self.covered_from) };
                self.covered_from = if covered && self.covered_from == 0 { self.focus } else { self.covered_from };
                // (A text box that takes focus this way has all its text selected, as in a
                // system dialog.)
                (self.focus, self.again, self.select_all) = (back, true, self.select_all || covered && back != 0);
            }
            _ => {}
        }
    }

    /// After a key scrolled the focused box's container by a page or to an end: focus goes onto
    /// what shows now, not out of view with what it was on.
    #[cold]
    fn go_paged(&mut self) {
        let Some((within, to)) = self.paged.take() else { return };
        let Some(around) = self.tree.specs.iter().position(|spec| spec.id == within) else { return };
        let inside = around as u32 + 1..self.tree.specs[around].end;
        let mut found: Option<(Id, f32)> = None;
        for (id, at) in self.stops() {
            if !inside.contains(&at) {
                continue;
            }
            if matches!(to, Paged::First) {
                found = Some((id, 0.0));
                break;
            }
            let r = self.tree.rect_of(at);
            let score = match to {
                Paged::At(y) => (r.y + r.h / 2.0 - y).abs(),
                _ => f32::NEG_INFINITY,
            };
            if matches!(to, Paged::Last) || found.is_none_or(|(_, best)| score.total_cmp(&best).is_lt()) {
                found = Some((id, score));
            }
        }
        if let Some((id, _)) = found {
            (self.focus, self.focus_shown, self.again) = (id, true, true);
        }
    }

    /// Where focus goes in box `at` (id `id`), which a key is scrolling by a page or to an end
    /// (Page Up, Page Down, Home, End: each 1 if pressed); `stuck` where the box could go no
    /// further. None where focus is not in it.
    #[cold]
    fn paged_to(&self, at: u32, id: Id, stuck: bool, [up, down, home, end]: [f32; 4]) -> Option<(Id, Paged)> {
        let on = self.stop_of(self.focus)?;
        if !(at + 1..self.tree.specs[at as usize].end).contains(&on) {
            return None;
        }
        let here = self.tree.rect_of(on);
        let to = match (home + up * stuck as i32 as f32 > 0.0, end + down * stuck as i32 as f32 > 0.0) {
            (true, _) => Paged::First,
            (_, true) => Paged::Last,
            _ => Paged::At(here.y + here.h / 2.0),
        };
        Some((id, to))
    }

    /// The nearest focusable box to `from` (at `here`) among `among` in direction `(axis, forward)`.
    #[cold]
    fn nearest_stop(&self, from: u32, here: Rect, among: std::ops::Range<u32>, axis: usize, forward: bool) -> Option<Id> {
        let mut best: Option<(f32, Id)> = None;
        for (id, at) in self.stops() {
            if !among.contains(&at) || at == from {
                continue;
            }
            let Some(far) = away(here, self.tree.rect_of(at), axis, forward) else { continue };
            if best.is_none_or(|(was, _)| far.total_cmp(&was).is_lt()) {
                best = Some((far, id));
            }
        }
        best.map(|(_, id)| id)
    }

    /// An arrow key nothing used moves focus to the nearest box that way. Inside a scroll box
    /// it stays inside while there is more that way: when the next box is not in view yet (a
    /// long list has only the visible rows), the box scrolls and the key counts once more.
    #[cold]
    fn step_focus(&mut self) {
        let Some(from) = self.stop_of(self.focus) else { return };
        // In a roving group (radio buttons, tabs), arrows go round the group.
        if self.rover(self.focus).is_some_and(|rover| self.rove(rover)) {
            return;
        }
        // (An arrow alone; with Control, which moves without selecting in a multi-select list;
        // or with Shift, which selects on the way: see `press_to_select`.)
        let arrows = [Key::Left, Key::Right, Key::Up, Key::Down].map(|key| [Mods::NONE, Mods::CTRL, Mods::SHIFT].map(|mods| (key, mods)));
        let Some((arrow, mods)) = arrows.into_iter().flatten().find(|(key, mods)| self.key(*key, *mods)) else { return };
        let (axis, forward, here) = (matches!(arrow, Key::Up | Key::Down) as usize, matches!(arrow, Key::Right | Key::Down), self.tree.rect_of(from));
        // The enclosing box with more content that way, if any.
        let mut around = self.tree.specs[from as usize].frame.parent;
        while around != NONE && !self.tree.overflows(around, axis) {
            around = self.tree.specs[around as usize].frame.parent;
        }
        let inside = if around == NONE { 0..0 } else { around + 1..self.tree.specs[around as usize].end };
        let (near, anywhere) = (self.nearest_stop(from, here, inside, axis, forward), self.nearest_stop(from, here, 0..NONE, axis, forward));
        // That box, if it can scroll further that way: its id and offset.
        let scrolled = self.tree.specs.get(around as usize).map(|spec| (spec.id, spec.offset, self.tree.scroll_end(around, axis)));
        let further = scrolled.filter(|(_, offset, end)| if forward { offset[axis] < end - 0.5 } else { offset[axis] > 0.5 });
        match (near.or(anywhere), further.filter(|_| near.is_none())) {
            (_, Some((id, mut offset, _))) => {
                offset[axis] += [here.w, here.h][axis] * if forward { 1.0 } else { -1.0 };
                self.scrolls.insert(id, offset);
                (self.again_key, self.again) = (Some((arrow, mods)), true);
            }
            (Some(to), None) => {
                (self.focus, self.focus_shown, self.reveal, self.again) = (to, true, true, true);
                self.stretched_to = if mods == Mods::SHIFT { to } else { 0 };
            }
            (None, None) => {}
        }
    }

    /// Arrow keys in a roving group, focus on `rover`: they go round the group, wrapping. Among
    /// radio buttons all four do, and the one reached selects itself; among tabs Left and Right
    /// do, Home and End go to the ends. Says whether focus moved.
    #[cold]
    fn rove(&mut self, rover: Rover) -> bool {
        let group: Vec<Id> = self.rovers.iter().filter(|other| other.group == rover.group).map(|other| other.id).collect();
        let (count, here) = (group.len() as i64, group.iter().position(|id| *id == rover.id).unwrap_or(0) as i64);
        let ways = [(Key::Right, 1), (Key::Left, -1), (Key::Down, 1), (Key::Up, -1), (Key::Home, -here), (Key::End, count - 1 - here)];
        let taken = |way: &usize| if rover.selects { *way < 4 } else { *way != 2 && *way != 3 };
        let Some(by) = (0..ways.len()).filter(taken).find(|way| self.key(ways[*way].0, Mods::NONE)).map(|way| ways[way].1) else { return false };
        let to = group[(here + by).rem_euclid(count) as usize];
        (self.focus, self.focus_shown, self.reveal, self.again) = (to, true, true, true);
        self.arrowed = if rover.selects { to } else { 0 };
        true
    }

    /// The box index of `id` if focus can reach it now, else `None`.
    fn stop_of(&self, id: Id) -> Option<u32> {
        if id == 0 {
            return None;
        }
        if let Some(&(layer, stop, at)) = self.reached.get(self.focus_slot.get())
            && stop == id
            && self.keyed[layer as usize]
        {
            return Some(at);
        }
        let (slot, (_, _, at)) = self.reached.iter().enumerate().find(|(_, (layer, stop, _))| *stop == id && self.keyed[*layer as usize])?;
        self.focus_slot.set(slot);
        Some(*at)
    }

    /// The boxes focus can be on now, in Tab order, each with its index: those in the topmost
    /// layer that keeps the keyboard, and in what lies over it.
    fn stops(&self) -> impl Iterator<Item = (Id, u32)> + '_ {
        self.reached.iter().filter(|(layer, ..)| self.keyed[*layer as usize]).map(|(_, id, at)| (*id, *at))
    }

    /// Each visible box's look, as a number that changes when the look does.
    fn mark(&mut self) {
        self.marks.clear();
        let reuse = self.text_hashes_ready;
        if !reuse {
            self.text_hashes.clear();
        }
        let mut text_i = 0;
        // (What was held until now is released by the time this is drawn.)
        let lit = if self.active != 0 && self.input.down[0] { self.active } else { self.hot };
        let ring = if self.focus_shown { self.focus } else { 0 };
        let pair = |a: u32, b: u32| (a as u64) << 32 | b as u64;
        // How text is written, as one number: size, colour, face, wrapping and alignment.
        let written = |font: Font, color: Color, wrap: bool, side: Align| {
            pair(font.size.to_bits(), color.0) ^ ((wrap as u64) << 8 | (side as u64) << 16 | (font.decoration as u64) << 20) << 40 ^ (font.face.number() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        };
        let Ui { tree, visible_boxes, marks, icons, shapes, pictures, scenes, blends, text_hashes, .. } = self;
        // A gradient's stops, as one number.
        let blend = |from: u32, to: u32| blends[from as usize..to as usize].iter().fold(1, |all, (at, color)| fold(all, pair(at.to_bits(), color.0)));
        for seen in visible_boxes.boxes.iter().filter(|seen| !seen.leaving) {
            let spec = &tree.specs[seen.at as usize];
            let scrolls = (spec.frame.scroll != [false; 2] || seen.at == PAGE) && (tree.has_bar(seen.at, 0) || tree.has_bar(seen.at, 1));
            let ringed = ring != 0 && spec.id == ring;
            // (A box that draws nothing keeps its place in the list, so that while nothing
            // moves this run's list matches the last one by index. A box with only a shadow
            // draws it.)
            if spec.fill.is_none() && spec.border.is_none() && spec.content == Content::None && spec.frame.shadow <= 0.0 && !scrolls && !ringed && spec.fade == 0 && spec.blur == 0 && spec.extra == 0 {
                marks.push((0, Rect::EMPTY));
                continue;
            }
            // Its content, as two numbers: what, and how.
            let [what, how] = match spec.content {
                Content::None => [0, 0],
                Content::Text { start, end, font, color, wrap, side } => [text_hash(&tree.strings, start, end, reuse, text_hashes, &mut text_i), written(font, color, wrap, side)],
                Content::Icon { icon, color } => [icons[icon as usize].look(), pair(icons[icon as usize].path.len() as u32, color.0)],
                Content::Shape { shape } => [shapes[shape as usize].key(), 0],
                Content::Picture { picture, keep } => [picture as u64 | (keep as u64) << 32, pictures.get(picture).map_or(0, |stored| stored.version as u64)],
                Content::Drawing { drawing, color, keep } => [drawing as u64 | (keep as u64) << 32, color.0 as u64],
                Content::Animation { animation, frame, keep } => [animation as u64 | (keep as u64) << 32, frame as u64],
                Content::Scene { scene } => [scenes.key(scene), 0],
                Content::Gradient { stops: [from, to], turn } => [blend(from, to), turn.map_or(u64::MAX, |turn| turn.to_bits() as u64)],
                // (A long list's stripes go by whether its first row is odd.)
                Content::Stripes { color, first_row } => [0x7374_7269_7065 ^ first_row.map_or(u64::MAX, |row| row as u64 & 1), color.0 as u64],
            };
            let marked = spec.select.map_or(u64::MAX, |[from, to]| pair(from, to));
            let flags = ringed as u32 | ((lit == bar_id(spec.id, 1)) as u32) << 1 | ((lit == bar_id(spec.id, 0)) as u32) << 2 | (spec.blur as u32) << 8;
            let words = [
                what,
                how,
                marked,
                pair(spec.fill.0, spec.border.0),
                pair(spec.border_width.to_bits(), spec.radius.to_bits()),
                pair(spec.frame.shadow.to_bits(), flags),
                pair(spec.offset[0].to_bits(), spec.offset[1].to_bits()),
                pair(tree.extent(seen.at, 0).to_bits(), tree.extent(seen.at, 1).to_bits()),
            ];
            // (How see-through it is goes in last, on its own: a layer is kept by the rest.)
            let mut acc = words.into_iter().fold(seen.place, fold);
            if spec.extra != 0 {
                acc = fold(acc, extra_hash(tree, seen.at, spec.extra));
            }
            let look = stir(acc);
            marks.push((look ^ fade_key(spec.fade), seen.area));
        }
        self.text_hashes_ready = true;
    }

    /// Where the text cursor is: kept for the editing box, and scrolled into view when it just
    /// moved.
    #[cold]
    fn place_cursor(&mut self) {
        let Some(at) = self.typed_in else { return };
        let (spec, place) = (&self.tree.specs[at as usize], &self.tree.places[at as usize]);
        let (Some([_, cursor]), Content::Text { start, end, font, wrap, side, .. }) = (spec.select, spec.content) else { return };
        let (start, cursor) = (start as usize, start as usize + cursor as usize);
        // Text that does not wrap is one line.
        let whole = [Line { start, end: end as usize, width: place.fit[0] }];
        let lines = if wrap { &self.tree.lines[place.lines.0 as usize..place.lines.1 as usize] } else { &whole[..] };
        let row = lines.iter().rposition(|l| l.start <= cursor).unwrap_or(0);
        let Some(line) = lines.get(row) else { return };
        // (A line runs the way its paragraph does; a right-to-left one starts at the right, as
        // `Painter::words` draws it.)
        let paragraph = crate::text::Paragraph::of(&self.tree.strings[start..end as usize], line.start - start..line.end - start);
        let leftward = paragraph.right_to_left;
        let (text, after) = (&self.tree.strings[line.start..line.end], self.edit.after);
        let carets = crate::text::marks(self.text.as_mut(), text, line.start, line.width, font, self.scale, paragraph, [0; 2], Some(cursor), after, &mut Vec::new()).unwrap_or_default();
        #[cfg(feature = "right-to-left")]
        let [x, other] = carets;
        #[cfg(not(feature = "right-to-left"))]
        let x = carets;
        let inside = self.tree.rect_of(at).inset(spec.frame.pad);
        let side = [0.0, 0.5, 1.0, 0.0][side as usize];
        let shift = ((inside.w - line.width).max(0.0) * if leftward { 1.0 - side } else { side }).round();
        let x = x + shift;
        self.edit.laid_out(lines, start, pt(inside.x, inside.y), place.line_height, inside.w);
        let spot = rect(inside.x + x, inside.y + row as f32 * place.line_height, 1.0, place.line_height);
        // The cursor is marked by itself (both its halves, where split), so its blinking redraws
        // only it.
        #[cfg(not(feature = "right-to-left"))]
        self.marks.push((hash((at, spec.caret, spot.x.to_bits(), spot.y.to_bits())), spot.grow(1.0)));
        #[cfg(feature = "right-to-left")]
        {
            let both = spot.union(rect(inside.x + (other + shift), spot.y, 1.0, spot.h));
            self.marks.push((hash((at, spec.caret, spot.x.to_bits(), other.to_bits(), spot.y.to_bits())), both.grow(1.0)));
        }
        self.ime_area = Some(spot);
        if std::mem::take(&mut self.edit.reveal) {
            self.show(at, spot);
        }
    }

    /// Scrolls the boxes around box `at` so that `spot` is in view.
    #[cold]
    pub(crate) fn show(&mut self, at: u32, mut spot: Rect) {
        // How far to scroll so a stretch is in view; its start wins when it is too long.
        let slide = |at: f32, len: f32, view: f32, room: f32| if at < view { at - view } else { (at + len - view - room).max(0.0).min(at - view) };
        // A box whose content starts before its own edge is the visible part of something
        // larger (a cell partly under frozen columns): the rest shows when its container
        // scrolls back that far.
        let before = |spec: &Spec| (-spec.frame.pad.left).max(0.0);
        let kept_in_view = |spec: &Spec| spec.frame.pinned & FROZEN != 0;
        let (mut up, mut cut, mut kept) = (self.tree.specs[at as usize].frame.parent, before(&self.tree.specs[at as usize]), kept_in_view(&self.tree.specs[at as usize]));
        // (Whether a box stuck at the start of the innermost scroll box each way is still to be
        // allowed for.)
        let mut heading = [true; 2];
        while let Some(spec) = self.tree.specs.get(up as usize) {
            let (view, scroll) = (self.tree.view(up, self.tree.rect_of(up)).inset(spec.frame.pad), [self.tree.scrolls(up, 0), self.tree.scrolls(up, 1)]);
            // Vertically, the spot must fall between the boxes this one keeps in view; and each
            // way, past a box stuck at its start. A spot in one of those is in view at any
            // scroll.
            let [top, bottom] = self.tree.places[up as usize].bands;
            let ways = [scroll[0] && heading[0], scroll[1] && heading[1]];
            let over = self.tree.sticks.map_or([0.0; 2], |sticks| (sticks.over)(&self.tree, at, up, ways));
            heading = [heading[0] && !scroll[0], heading[1] && !scroll[1]];
            let down = if scroll[1] && !kept { slide(spot.y, spot.h, view.y + top + over[1], view.h - top - bottom - over[1]) } else { 0.0 };
            // (For a box that scrolls sideways with another, that other is scrolled.)
            let with = self.follows.iter().find(|(follows, _)| *follows == spec.id).map(|(_, with)| *with);
            (up, cut, kept) = (spec.frame.parent, cut + before(spec), kept_in_view(spec));
            let across = if scroll[0] || with.is_some() { slide(spot.x, spot.w, view.x + over[0], view.w - over[0]) - std::mem::take(&mut cut) } else { 0.0 };
            let by = [across, down];
            if by == [0.0; 2] {
                continue;
            }
            let id = with.unwrap_or(spec.id);
            let was = self.scrolls.get(&id).copied().unwrap_or_default();
            self.scrolls.insert(id, [was[0] + by[0], was[1] + by[1]]);
            spot = spot.moved(-by[0], -by[1]);
        }
    }

    /// Keys that scroll: Page Up, Page Down, Home, End; and with nothing focused, Left and Right.
    #[cold]
    fn scroll_keys(&mut self) -> [f32; 6] {
        let arrows = self.focus == 0;
        let keys = [Key::PageUp, Key::PageDown, Key::Home, Key::End, Key::Left, Key::Right];
        keys.map(|key| ((arrows || !matches!(key, Key::Left | Key::Right)) && self.key(key, Mods::NONE)) as i32 as f32)
    }

    /// Updates a scroller's stored offset when it changed.
    #[cold]
    fn set_scroll(&mut self, id: Id, stored: Option<[f32; 2]>, offset: [f32; 2]) {
        if offset == [0.0; 2] && stored.is_some() {
            self.scrolls.remove(&id);
        } else if offset != [0.0; 2] && stored != Some(offset) {
            self.scrolls.insert(id, offset);
        }
    }

    /// Advances active smooth-scroll glides to `self.now` and schedules the next frame while moving.
    #[cold]
    fn step_smooth_scroll(&mut self) {
        if self.preferences.current.reduced_motion {
            self.asks.smooth.clear();
            return;
        }
        let frame = self.frame_period();
        let mut updates: Vec<(Id, [f32; 2])> = Vec::new();
        let active = {
            let Ui { tree, scrollers, scrolls, asks, now, .. } = self;
            let mut offsets = |id: Id| {
                let at = scrollers.iter().copied().find(|&at| tree.specs[at as usize].id == id)?;
                let cur = scrolls.get(&id).copied().unwrap_or(tree.specs[at as usize].offset);
                let max = [0, 1].map(|axis| if tree.scrolls(at, axis) { tree.scroll_end(at, axis) } else { 0.0 });
                Some((cur, max))
            };
            asks.step_smooth(*now, frame, &mut offsets, &mut |id, next| updates.push((id, next)))
        };
        self.again |= !updates.is_empty();
        for (id, offset) in updates {
            let stored = self.scrolls.get(&id).copied();
            self.set_scroll(id, stored, offset);
        }
        if active {
            self.wake_after(frame);
        }
    }

    /// Scrolling: by the wheel (the innermost box under the pointer with more content, each
    /// axis separately) or by dragging a bar. Nothing scrolls past its end.
    fn scroll(&mut self) {
        if self.asks.smooth.is_active() {
            self.step_smooth_scroll();
        }
        let (wheel, pointer) = (std::mem::take(&mut self.input.wheel), self.input.pointer);
        // Page Up and Down go a page (less two lines), Home and End to the end, where no part
        // asked for the key (least of all a text box). They scroll what the wheel would;
        // without the pointer over a scroll box, the first one.
        // (With nothing focused, Left and Right scroll sideways a line.)
        let keys = if self.input.strokes.is_empty() { [0.0; 6] } else { self.scroll_keys() };
        let (key_x, key_y) = (keys[4] + keys[5] > 0.0, keys[0] + keys[1] + keys[2] + keys[3] > 0.0);
        let in_reach = &self.visible_boxes.scrollers[self.visible_boxes.covered.min(self.visible_boxes.scrollers.len())..];
        let under = |axis: usize| in_reach.iter().rev().find(|s| pointer.is_some_and(|p| s.visible.contains(p)) && self.tree.overflows(s.at, axis)).map(|s| s.at);
        let wheeled = [if wheel[0] != 0.0 || key_x { under(0) } else { None }, if wheel[1] != 0.0 || key_y { under(1) } else { None }];
        let first = |axis: usize| wheeled[axis].or_else(|| in_reach.iter().find(|s| self.tree.overflows(s.at, axis)).map(|s| s.at));
        let keyed = [if key_x { first(0) } else { None }, if key_y { first(1) } else { None }];
        let mouse = pointer.filter(|_| self.input.pressed[0] || self.input.down[0]);
        let mut started_smooth = false;
        for i in 0..self.scrollers.len() {
            let at = self.scrollers[i];
            started_smooth |= self.scroll_one(at, wheel, wheeled, keyed, keys, mouse);
        }
        if started_smooth && self.asks.smooth.is_active() {
            self.step_smooth_scroll();
        }
    }

    /// Updates one scroll box `at` for drag, keys, app requests, and wheel (instant or smooth).
    /// Returns `true` when a new smooth wheel glide was queued.
    #[allow(clippy::too_many_arguments)]
    fn scroll_one(&mut self, at: u32, wheel: [f32; 2], wheeled: [Option<u32>; 2], keyed: [Option<u32>; 2], keys: [f32; 6], mouse: Option<Point>) -> bool {
        let [up, down, home, end, left, right] = keys;
        let paged = |room: f32| (down - up) * (room - 40.0).max(20.0) + (end - home) * f32::MAX / 2.0;
        let (id, was) = (self.tree.specs[at as usize].id, self.tree.specs[at as usize].offset);
        let stored = if self.scrolls.is_empty() { None } else { self.scrolls.get(&id).copied() };
        let mut offset = stored.unwrap_or(was);
        // (Where the app asked it to go, if it did: see `scroll_state`.)
        let asked = if self.asks.scroll_requests.is_empty() { None } else { self.asks.take_scroll_request(id) };
        let drag = mouse.filter(|_| (0..2).any(|a| self.hot == bar_id(id, a) && self.input.pressed[0] || self.active == bar_id(id, a) && self.input.down[0]));
        let lies = drag.and_then(|_| self.visible_boxes.scrollers.iter().find(|s| s.at == at).map(|s| s.rect));
        let (mut wheel_delta, mut override_smooth) = ([0.0; 2], false);
        for axis in 0..2 {
            let held = lies.and_then(|r| bar(&self.tree, at, r, axis)).zip(drag).and_then(|(bar, p)| self.drag_bar(at, axis, bar, p));
            // (Keys scroll the box they are for: sideways a line, down a page.)
            let by_key = if keyed[axis] == Some(at) { [(right - left) * LINE, paged(self.tree.available(at, 1))][axis] } else { 0.0 };
            let by_wheel = if wheeled[axis] == Some(at) { wheel[axis] } else { 0.0 };
            let by_person = by_key + by_wheel;
            let by_check = if offset[axis] != was[axis] && by_person == 0.0 { 1.0 } else { by_person };
            let req = asked.and_then(|asked| asked.to(axis, by_check));
            override_smooth |= held.is_some() || by_key != 0.0 || req.is_some();
            wheel_delta[axis] = by_wheel;
            let to = held.or(req).unwrap_or(offset[axis] + by_person);
            // (`0.0 - shift`, not `-shift`: with no shift that would be -0.0, a different
            // number, and a box scrolled back to its start would never be seen to settle. And
            // `+ 0.0`: `min` and `max` of two zeros may give either, by how they are compiled.)
            offset[axis] = to.min(self.tree.scroll_end(at, axis)).max(0.0 - self.tree.shift(at, axis)) + 0.0;
        }
        let mut started_smooth = false;
        let shift = [self.tree.shift(at, 0), self.tree.shift(at, 1)];
        if override_smooth && self.asks.smooth.is_active() {
            self.asks.smooth.cancel(id);
        } else if !override_smooth && self.asks.smooth.enabled() && wheel_delta != [0.0; 2] && shift == [0.0; 2] {
            let max = [0, 1].map(|axis| if self.tree.scrolls(at, axis) { self.tree.scroll_end(at, axis) } else { 0.0 });
            offset = self.asks.smooth_wheel(id, wheel_delta, stored.unwrap_or(was), max, self.preferences.current.reduced_motion);
            started_smooth = true;
        }
        self.again |= offset != was || self.update_gutter(at);
        if let Some(ended) = self.asks.ended {
            ended(self, at, id, offset[1]);
        }
        // (Focus in a box a key pages goes onto what shows then.)
        if keyed[1] == Some(at) {
            self.paged = self.paged_to(at, id, offset == was, [up, down, home, end]);
            self.again |= self.paged.is_some();
        }
        if offset != stored.unwrap_or_default() {
            self.set_scroll(id, stored, offset);
        }
        started_smooth
    }

    /// A box scrolled vertically by a bar keeps the bar's track free of its content, so the bar
    /// never covers any. It does so from the next description: widths were settled before it
    /// was known how tall the content is and whether it needs a bar. Says whether that changes
    /// now for box `at`; then the window is described once more before anything is drawn.
    /// (Content that grows taller when narrower could lose the bar by making room for it and
    /// regain it by taking the room: a box that flips twice in a row keeps the track free until
    /// its size changes.)
    fn update_gutter(&mut self, at: u32) -> bool {
        let (spec, dim) = (&self.tree.specs[at as usize], self.tree.places[at as usize].dim);
        let (id, reserved, wanted) = (spec.id, spec.frame.reserve_gutter, self.tree.has_bar(at, 1));
        if reserved == wanted && self.gutters.is_empty() {
            return false;
        }
        self.update_gutter_slow(id, reserved, wanted, dim)
    }

    #[cold]
    fn update_gutter_slow(&mut self, id: Id, reserved: bool, wanted: bool, dim: [f32; 2]) -> bool {
        let prev = self.gutters.get(&id).copied();
        let mut gutter = prev.unwrap_or_default();
        let flips = reserved != wanted && !(reserved && gutter.pinned == dim);
        gutter = match flips {
            true => Gutter { reserved: wanted, flips: gutter.flips.saturating_add(1), pinned: if wanted && gutter.flips > 0 { dim } else { gutter.pinned } },
            false => Gutter { flips: 0, ..gutter },
        };
        if gutter == Gutter::default() && prev.is_some() {
            self.gutters.remove(&id);
        } else if gutter != Gutter::default() && prev != Some(gutter) {
            self.gutters.insert(id, gutter);
        }
        flips
    }

    /// The bar scrolling box `at` along `axis` (its track, the bar's start and length), with
    /// the pointer at `p`: the scroll offset while the bar is held.
    #[cold]
    fn drag_bar(&mut self, at: u32, axis: usize, (strip, from, long): (Rect, f32, f32), p: Point) -> Option<f32> {
        let id = bar_id(self.tree.specs[at as usize].id, axis);
        let (p, start, run) = [(p.x, strip.x, strip.w), (p.y, strip.y, strip.h)][axis];
        if self.hot == id && self.input.pressed[0] {
            // Grabbed on the bar, it is held where grabbed. Pressed beside it, the bar's middle
            // comes to the pointer.
            let caught = if p >= from && p < from + long { p - from } else { long / 2.0 };
            (self.active, self.grab) = (id, pt(caught, caught));
        }
        let held = self.active == id && self.input.down[0];
        let left_out = self.tree.shift(at, axis);
        held.then(|| (p - self.grab.x - start) / (run - long).max(1.0) * (self.tree.scroll_end(at, axis) + left_out) - left_out)
    }

    /// The part of the window where this run's boxes differ from the last run's: the bounding
    /// rectangle, which the run returns, and the regions within it, far fewer pixels when two
    /// small changes lie far apart.
    pub(crate) fn find_changes(&mut self) {
        let window = rect(0.0, 0.0, self.size.w, self.size.h);
        let Ui { counts, marks, shown, places, dirty, .. } = self;
        // Each change widens that rectangle and joins the waiting regions, which still hold
        // earlier changes nobody has drawn.
        let waiting = *dirty;
        let mut note = |area: Rect| {
            *dirty = dirty.union(area);
            take_in(places, area.intersect(window));
        };
        note(waiting);
        // Nothing moved since the last run: the visible boxes match one for one, and a box
        // whose look changed is redrawn.
        if !self.boxes_moved && marks.len() == shown.len() {
            find_changed(marks, shown, &mut note);
        } else {
            find_moved(counts, marks, shown, &mut note);
        }
        drop(note);
        if self.shows.transform.is_some() && !dirty.is_empty() {
            expand_transforms(&self.tree, &self.visible_boxes.boxes, window, places, dirty);
        }
        // Anything that changed behind a backdrop-blur box invalidates the whole blurred box so
        // partial redraws match full redraws pixel for pixel.
        if self.shows.backdrop_blur.is_some() && !dirty.is_empty() {
            expand_backdrop_blurs(&self.tree, &self.visible_boxes.boxes, window, places, dirty);
        }
        // Regions that came to touch merge. Where they cover most of their bounding rectangle,
        // that is drawn in one go.
        let around = if places.len() <= 1 {
            places.first().copied().unwrap_or(Rect::EMPTY)
        } else {
            while let Some((one, other)) = touching(places) {
                let gone = places.swap_remove(other);
                places[one] = places[one].union(gone);
            }
            let around = places.iter().fold(Rect::EMPTY, |all, place| all.union(*place));
            if places.iter().map(|place| place.w * place.h).sum::<f32>() * 2.0 > around.w * around.h {
                places.clear();
                take_in(places, around);
            }
            around
        };
        (self.dirty, self.around) = (self.dirty.intersect(window), around);
    }
    /// The regions changed since last drawn or asked: the rectangles the runs since returned
    /// hold them all. Where two changes lie far apart, drawing and presenting each region alone
    /// is much less work than their bounding rectangle. (Cleared once asked.
    /// [`Surface::redraw`](crate::Surface::redraw) handles this itself.)
    pub fn changes(&mut self) -> std::vec::Drain<'_, Rect> {
        self.around = Rect::EMPTY;
        self.places.drain(..)
    }

    /// Draws the window onto a canvas: all of it, or the strip the canvas covers.
    pub fn paint(&mut self, canvas: &mut Canvas) {
        let mut painter = Painter {
            tree: &self.tree,
            icons: &self.icons,
            shapes: &self.shapes,
            pictures: &mut self.pictures,
            drawings: &mut self.drawings,
            animations: &mut self.animations,
            shows: self.shows,
            scenes: &mut self.scenes,
            blends: &self.blends,
            masks: &mut self.masks,
            text: self.text.as_mut(),
            theme: &self.theme,
            focus: if self.focus_shown { self.focus } else { 0 },
            bar: if self.active != 0 { self.active } else { self.hot },
            clips: &mut self.clips,
            stops: &mut self.stops,
            after: self.edit.after,
            spelling: &self.asks.spelling,
            fading: &mut self.fading,
            blur_gen: self.blur_gen,
        };
        painter.draw(&self.visible_boxes.boxes, canvas);
    }
}

/// What the user does with any box, and what time does: pressed, held, dragged, woken, hovered
/// a while.
impl Ui {
    /// The id of the layer being described: its root's.
    pub(crate) fn layer_id(&self) -> Id {
        let layer = self.open.last().and_then(|open| self.layers.get(open.layer as usize));
        layer.map_or(0, |layer| self.tree.specs[layer.root as usize].id)
    }

    /// What the user is doing with the box of this id.
    pub fn interact(&mut self, id: Id) -> Response {
        let rect = self.visible_boxes.rects.get(&id).copied().unwrap_or(Rect::EMPTY);
        if !self.enabled {
            self.asked = Response { id, rect, ..Default::default() };
            return self.asked;
        }
        let hovered = self.hot == id;
        if hovered && self.input.pressed[0] {
            let at = self.input.pointer.unwrap_or_default();
            (self.active, self.grab) = (id, pt(at.x - rect.x, at.y - rect.y));
        }
        let pressed = self.active == id && self.input.down[0];
        let clicked = self.active == id && hovered && self.input.released[0];
        let (right_clicked, middle_clicked, double_clicked) = (hovered && self.input.pressed[1], hovered && self.input.pressed[2], clicked && self.input.clicks == 2);
        self.again |= clicked | middle_clicked;
        // (Over it: the pointer lies in it, and the box under the pointer is of the layer being
        // described, not one over it.)
        let over = self.input.pointer.is_some_and(|at| rect.contains(at)) && self.hot_layer == self.layer_id();
        self.asked = Response { id, rect, hovered, contains_pointer: over, pressed, clicked, right_clicked, middle_clicked, double_clicked, focused: self.focus == id, changed: false };
        self.asked
    }
    /// The same, for something pressed to act: Enter or Space click it too while it has focus.
    /// (Space with Control or Shift too: in a multi-select list those add one or a range, and
    /// `mods` says which.)
    pub fn press(&mut self, id: Id) -> Response {
        let mut response = self.interact(id);
        if !response.focused {
            return response;
        }
        let enter = |ui: &mut Ui, mods: Mods| mods == Mods::NONE && ui.key(Key::Enter, mods);
        let with = [Mods::NONE, Mods::CTRL, Mods::SHIFT].into_iter().find(|mods| enter(self, *mods) || self.key(Key::Space, *mods));
        if let Some(mods) = with {
            (response.clicked, self.input.mods, self.again) = (true, mods, true);
        }
        response
    }
    /// The same, for a selectable part: a list or table row. Shift plus an arrow that brings
    /// focus onto it presses it as a Shift-click would, selecting the rows on the way (as
    /// [`Selection::click`](crate::Selection::click) does with [`ui.mods()`](Ui::mods)).
    pub fn press_to_select(&mut self, id: Id) -> Response {
        let mut response = self.press(id);
        if id != 0 && self.stretched_to == id {
            (response.clicked, self.input.mods, self.stretched_to, self.again) = (true, Mods::SHIFT, 0, true);
        }
        response
    }

    /// Where the pointer is, while over the window.
    pub fn pointer(&self) -> Option<Point> {
        self.input.pointer
    }
    /// The pointer's look over the box being described (set it when hovered).
    pub fn set_cursor(&mut self, cursor: Cursor) {
        self.cursor = cursor;
    }
    /// Disables what is described from here on, or enables it again. Disabled boxes are paler,
    /// take no input, and Tab skips them.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }
    /// Runs `body` with the enabled state set to `enabled`, restoring the previous state when
    /// `body` returns.
    #[inline]
    pub fn with_enabled<R>(&mut self, enabled: bool, body: impl FnOnce(&mut Self) -> R) -> R {
        let was = self.enabled;
        self.enabled = enabled;
        let out = body(self);
        self.enabled = was;
        out
    }
    /// Runs the interface on every pointer move, not only when it enters another box: for a box
    /// that shows something at the pointer (a chart's crosshair). Call it every run while
    /// wanted, usually while the box is `hovered`. Otherwise a move over nothing new costs
    /// nothing.
    pub fn follow_pointer(&mut self) {
        self.moves_wanted = true;
    }
    /// Asks for one more description pass before painting: the app changed state that boxes
    /// described earlier in this pass do not yet reflect.
    ///
    /// **When you do *not* need `rerun()`:** clicks ([`Response::clicked`]), consumed keyboard
    /// input ([`key`](Self::key), [`keys`](Self::keys), [`typed`](Self::typed)), and built-in
    /// mutating widgets ([`checkbox`](Self::checkbox), [`slider`](Self::slider),
    /// [`text_box`](Self::text_box), [`number`](Self::number), [`hex`](Self::hex),
    /// [`keystroke_box`](Self::keystroke_box), etc.) already schedule a rerun automatically.
    ///
    /// **When you *do* need `rerun()`:** mutating app state mid-run in response to signals that do
    /// not schedule a rerun on their own—such as [`Response::hovered`],
    /// [`Response::right_clicked`], [`Response::pressed`], [`pointer`](Self::pointer), or messages
    /// drained from a [`Channel`](crate::Channel) after earlier widgets already read that state.
    pub fn rerun(&mut self) {
        self.again = true;
    }
    /// Asks for a run this long from now, even if nothing happens.
    #[doc(alias("timer"))]
    pub fn wake_after(&mut self, wait: Duration) {
        // (`Duration::MAX` is never.)
        self.wake_calls = self.wake_calls.wrapping_add(1);
        let at = self.now.saturating_add(wait);
        self.wake = Some(self.wake.map_or(at, |sooner| sooner.min(at)));
    }
    /// A handle that wakes this window's event loop from another thread.
    #[must_use]
    pub fn waker(&self) -> crate::Waker {
        crate::Waker
    }
    /// Creates a multi-producer, single-consumer channel whose [`Sender`](crate::Sender) wakes
    /// this window whenever background threads send updates.
    #[must_use = "use the returned sender and channel"]
    pub fn channel<T>(&self) -> (crate::Sender<T>, crate::Channel<T>) {
        crate::channel(self.waker())
    }
    /// Turns display-synced smooth wheel scrolling on or off (off by default).
    ///
    /// When enabled, mouse-wheel notches glide smoothly at the display's refresh rate
    /// ([`frame_period`](Self::frame_period)) and snap immediately under
    /// [`reduced_motion`](Self::reduced_motion).
    pub fn set_smooth_scroll(&mut self, on: bool) {
        self.asks.smooth.set_enabled(on);
    }
    /// Whether display-synced smooth wheel scrolling is enabled.
    #[must_use]
    pub fn smooth_scroll(&self) -> bool {
        self.asks.smooth.enabled()
    }
    /// Memoizes a pure UI subtree keyed by `key`.
    ///
    /// While `key` and ambient environment (scale, viewport size, theme, system preferences,
    /// focus, enabled state, scroll offsets) are unchanged and neither pointer nor keyboard
    /// interaction targets the subtree, `body` is skipped and its recorded boxes splice straight
    /// into the frame. Subtrees with side effects (timers, animations, popups, active text input,
    /// tables, custom shapes, or HDR brightness) fall back to running live.
    pub fn memo(&mut self, key: impl std::hash::Hash, body: impl FnOnce(&mut Self)) {
        let Some(around) = self.open.last() else {
            body(self);
            return;
        };
        if around.cells || around.row > 0.0 || self.join_next || self.cells_next {
            body(self);
            return;
        }
        let (parent, layer, id_seed, children) = (around.at, around.layer, around.id_seed, around.children);
        let slot_id = stir(fold(id_seed, hash((children, MEMO_SALT))));
        let (key_hash, env_hash) = (hash(key), self.memo_env_hash(layer));
        if self.try_memo_hit(slot_id, key_hash, env_hash, parent, layer) {
            return;
        }
        self.memo_miss(slot_id, key_hash, env_hash, body);
    }
    /// Attempts to splice the cached subtree for `slot_id`; returns `true` on cache hit.
    fn try_memo_hit(&mut self, slot_id: Id, key_hash: u64, env_hash: u64, parent: u32, layer: u32) -> bool {
        if self.listening || !self.files.is_empty() || self.crossing.text.is_some() {
            return false;
        }
        let has_key = !self.input.strokes.is_empty() || self.input.tabbed.is_some();
        if !self.memo.can_reuse(slot_id, key_hash, env_hash, self.input.pointer, self.prev_pointer, self.focus, has_key) {
            return false;
        }
        let drag_id = self.dragging.map_or(0, |(id, _)| id);
        if self.memo.contains_id(slot_id, self.active) || self.memo.contains_id(slot_id, self.hot) || self.memo.contains_id(slot_id, drag_id) {
            return false;
        }
        if !self.memo.scrollers_match(slot_id, &self.scrolls, &self.gutters) {
            return false;
        }
        let Ui { memo, tree, text_said, same_text, blends, icons, reachable, scrollers, .. } = self;
        let Some(meta) = memo.splice_full(slot_id, tree, parent, text_said, same_text, blends, icons, reachable, scrollers, layer) else {
            return false;
        };
        if let Some(around) = self.open.last_mut() {
            around.children += 1;
        }
        self.layout_key = fold(self.layout_key, meta.layout_sig);
        self.offsets_key = fold(self.offsets_key, meta.offsets_sig);
        if meta.has_hidden {
            self.hiding = Some(Ui::keep_from_hidden);
        }
        true
    }
    /// Runs `body` inside an isolated id scope on a cache miss and captures the subtree if pure.
    fn memo_miss(&mut self, slot_id: Id, key_hash: u64, env_hash: u64, body: impl FnOnce(&mut Self)) {
        let was_hovered_rect = self.input.pointer.is_some_and(|p| self.memo.rect_contains(slot_id, p));
        self.push_id(slot_id);
        let snap = self.memo_snap();
        let guard = self.memo.begin_miss(slot_id, key_hash, env_hash, self.tree.specs.len(), self.text_said, self.blends.len(), self.layout_key, self.offsets_key, self.focus);
        body(self);
        let pure = self.memo_snap() == snap;
        if self.open.len() == snap.open && self.id_scopes.len() == snap.id_scopes {
            self.pop_id();
        }
        if !pure {
            self.memo.invalidate(slot_id);
            return;
        }
        let Some((layout_sig, offsets_sig)) = self.memo.capture_full(&guard, &self.tree, self.text_said, &self.blends, &self.icons, Rect::EMPTY) else {
            return;
        };
        self.layout_key = fold(guard.saved_layout_key, layout_sig);
        self.offsets_key = fold(guard.saved_offsets_key, offsets_sig);
        if was_hovered_rect || self.memo.contains_id(slot_id, self.hot) || self.memo.contains_id(slot_id, self.active) {
            self.memo.mark_captured_live(slot_id);
        }
    }
    /// Captures all side-effect counters checked before and after a [`Ui::memo`] miss.
    fn memo_snap(&self) -> MemoSnap {
        MemoSnap {
            open: self.open.len(),
            id_scopes: self.id_scopes.len(),
            layers: self.layers.len(),
            popups: self.popups.len(),
            popup_triggers: self.popup_triggers.len(),
            wake_calls: self.wake_calls,
            again: self.again,
            rovers: self.rovers.len(),
            tracks: self.tracks.len(),
            follows: self.follows.len(),
            measures: self.measures.len(),
            bar: self.bar.len(),
            typed_in: self.typed_in,
            shapes_used: self.shapes_used,
            pointer_shown: self.pointer_shown,
            moves_wanted: self.moves_wanted,
            title_bar: self.window_state.title_bar,
            maximize_button: self.window_state.maximize_button,
            takes_tab: self.takes_tab,
            dialog_escape: self.dialog_escape,
            touch_dragged: self.touch.dragged.len(),
            touch_zooms: self.touch.zooms.len(),
            asks_lists: self.asks.lists.len(),
            scroll_requests: self.asks.scroll_requests.len(),
            into_view: self.asks.into_view,
            seconds: self.seconds.len(),
            notified: self.notified.len(),
            docks: self.docks.len(),
            dock_bars: self.dock_bars.len(),
            pan_zoom: self.pan_zoom_views.this_run.len(),
            held_asked: self.input.held_asked,
            enabled: self.enabled,
            join_next: self.join_next,
            cells_next: self.cells_next,
            cursor: self.cursor,
            notes: self.notes.len(),
            dragging: self.dragging,
            title_set: self.title.is_some(),
            quit: self.quit,
            on_top_set: self.on_top.is_some(),
            forward: self.forward,
            file_ask_set: self.file_ask.is_some(),
            announced: self.announced.len(),
            recording_key: self.recording_key,
            #[cfg(feature = "hdr")]
            hdr_bright: self.light.bright.len(),
        }
    }
    /// Hashes ambient UI environment that can affect layout or painting of a memoized subtree.
    fn memo_env_hash(&self, layer: u32) -> u64 {
        let t = &self.theme;
        let p = &self.preferences.current;
        let colors = [
            t.bg.0,
            t.panel.0,
            t.raised.0,
            t.hover.0,
            t.selected.0,
            t.line.0,
            t.line_strong.0,
            t.text.0,
            t.text_dim.0,
            t.text_faint.0,
            t.accent.0,
            t.on_accent.0,
            t.red.0,
            t.amber.0,
            t.green.0,
            t.blue.0,
        ];
        let fonts = (
            t.font.face.number(),
            t.font.size.to_bits(),
            t.font.decoration as u8,
            t.small_font.face.number(),
            t.small_font.size.to_bits(),
            t.small_font.decoration as u8,
            t.radius.to_bits(),
            t.control_height.to_bits(),
            t.gap.to_bits(),
        );
        let contrast = p.high_contrast.map(|hc| [hc.background.0, hc.text.0, hc.link.0, hc.disabled.0, hc.selected.0, hc.selected_text.0, hc.button.0, hc.button_text.0]);
        let prefs = (p.dark, p.reduced_motion, p.text_scale.to_bits(), p.accent.map(|c| c.0), contrast);
        let ambient =
            (self.scale.to_bits(), self.size.w.to_bits(), self.size.h.to_bits(), self.window_focused, self.enabled, self.listening, layer, self.edit_room[0].to_bits(), self.edit_room[1].to_bits());
        hash((colors, fonts, prefs, ambient))
    }
    /// End-of-run housekeeping for [`Ui::memo`]: saves pointer and evicts untouched slots.
    fn finish_memo(&mut self) {
        self.prev_pointer = self.input.pointer;
        self.memo.retain_used();
    }
    /// Sets the window's current display refresh rate in Hz (clamped to 30–360 Hz).
    #[allow(dead_code)]
    /// Sets the display refresh rate in Hz (clamped to `30.0..=360.0`), pacing [`spring`](Self::spring),
    /// [`animate`](Self::animate), smooth scrolling, and [`frame_period`](Self::frame_period).
    ///
    /// Built-in window hosts update this automatically when windows open or move between monitors;
    /// custom hosts driving [`Surface`](crate::Surface) or an external renderer can call it directly.
    pub fn set_refresh_hz(&mut self, hz: f32) {
        if hz.is_finite() && hz > 0.0 {
            self.refresh_hz = hz.clamp(30.0, 360.0);
        }
    }
    /// The current display refresh rate in Hz (e.g. 60, 120, 144, or 240).
    #[must_use]
    pub fn refresh_hz(&self) -> f32 {
        self.refresh_hz
    }
    /// Target interval between animation frames for the current display (e.g. 8.33 ms at 120 Hz,
    /// 4.17 ms at 240 Hz).
    #[must_use]
    pub fn frame_period(&self) -> Duration {
        Duration::from_micros((1_000_000.0 / self.refresh_hz.clamp(30.0, 360.0)).round() as u64)
    }
    /// A number easing to `target` over `over`, where it would otherwise jump: give it what a
    /// size or position should be, and use what comes back. `id` names the number. While it
    /// moves the interface keeps running. One not asked for in a run is forgotten, and starts
    /// where told when asked again. (With reduced motion, it is there at once.)
    #[doc(alias("animation"))]
    pub fn animate(&mut self, id: Id, target: f32, over: Duration) -> f32 {
        fn retain_tweens(any: &mut dyn std::any::Any) {
            if let Some(tweens) = any.downcast_mut::<ById<Tween>>() {
                tweens.retain(|_, tween| std::mem::take(&mut tween.asked));
            }
        }
        // (A NaN or infinite target, or reduced motion: it is there at once, and any transition
        // is forgotten.)
        if !target.is_finite() || self.preferences.current.reduced_motion {
            if let Some(tweens) = self.tweens.as_deref_mut().and_then(|any| any.downcast_mut::<ById<Tween>>()) {
                tweens.remove(&id);
            }
            return target;
        }
        let now = self.now;
        self.tweens_retain = Some(retain_tweens);
        let any = self.tweens.get_or_insert_with(|| Box::new(ById::<Tween>::default()));
        let Some(tweens) = any.downcast_mut::<ById<Tween>>() else { return target };
        let tween = tweens.entry(id).or_insert(Tween { from: target, to: target, since: now, asked: true });
        if tween.to != target {
            *tween = Tween { from: tween.at(now, over), to: target, since: now, asked: true };
        }
        tween.asked = true;
        let value = tween.at(now, over);
        if value != target {
            self.wake_after(self.frame_period());
        }
        value
    }

    /// A number pulled toward `target` by a damped [`Spring`], keeping its velocity when `target`
    /// changes mid-motion. `id` names the number. While it moves the interface keeps running; one
    /// not asked for in a run is forgotten. (With reduced motion, it snaps to `target` at once.)
    #[doc(alias("animation"))]
    pub fn spring(&mut self, id: Id, target: f32, spring: Spring) -> f32 {
        fn retain_springs(any: &mut dyn std::any::Any) {
            if let Some(springs) = any.downcast_mut::<ById<SpringState>>() {
                springs.retain(|_, state| std::mem::take(&mut state.asked));
            }
        }
        if !target.is_finite() || self.preferences.current.reduced_motion {
            if let Some(springs) = self.springs.as_deref_mut().and_then(|any| any.downcast_mut::<ById<SpringState>>()) {
                springs.remove(&id);
            }
            return target;
        }
        let now = self.now;
        self.springs_retain = Some(retain_springs);
        let any = self.springs.get_or_insert_with(|| Box::new(ById::<SpringState>::default()));
        let Some(springs) = any.downcast_mut::<ById<SpringState>>() else { return target };
        let state = springs.entry(id).or_insert(SpringState { value: target, velocity: 0.0, at: now, asked: true });
        state.asked = true;
        let moving = state.step(now, target, spring);
        let value = state.value;
        if moving {
            self.wake_after(self.frame_period());
        }
        value
    }

    /// While the pointer holds box `of`: how far it moved since grabbing, and `now` as it was
    /// then. Dragged things are placed from those, so they stay under the pointer whatever is
    /// laid out again meanwhile.
    pub fn drag_delta(&mut self, of: &Response, now: [f32; 4]) -> Option<(Point, [f32; 4])> {
        // (A finger landing on what is held drags it rather than scrolling.)
        self.touch.dragged.push(of.id);
        let at = self.input.pointer.filter(|_| of.pressed)?;
        if self.input.pressed[0] {
            self.caught = (at, now);
        }
        Some((pt(at.x - self.caught.0.x, at.y - self.caught.0.y), self.caught.1))
    }

    /// How far the pointer is from where it last grabbed something.
    pub(crate) fn gone(&self) -> Point {
        let at = self.input.pointer.unwrap_or(self.caught.0);
        pt(at.x - self.caught.0.x, at.y - self.caught.0.y)
    }
    /// Where the box of this id was at the last layout: its visible part.
    pub(crate) fn visible_rect(&self, id: Id) -> Rect {
        self.visible_boxes.rects.get(&id).copied().unwrap_or(Rect::EMPTY)
    }

    /// How many popups deep the box being described lies: 0 on the page.
    pub(crate) fn depth(&self) -> usize {
        self.open.last().map_or(0, |open| self.layers[open.layer as usize].depth as usize)
    }
}

/// The keyboard: keys pressed, text typed, and focus.
impl Ui {
    /// Was this key pressed since the last run, with exactly these modifiers? A key goes to the
    /// first that asks, so a focused text box uses its keys before a shortcut further down sees
    /// them. A taken key has the window described once more before drawing, as a click does:
    /// the app's change shows at once, also in boxes described earlier.
    pub fn key(&mut self, key: Key, mods: Mods) -> bool {
        let Some(at) = self.input.strokes.iter().position(|s| matches!(s, Stroke::Key(k, m) if (*k, *m) == (key, mods))) else { return false };
        self.input.strokes.remove(at);
        self.again = true;
        true
    }
    /// The same, with keys written as a menu shows them: [`ui.keys("Ctrl+S")`](Ui::keys),
    /// [`ui.keys("F2")`](Ui::keys). So a menu row is `"Save\tCtrl+S"` and the shortcut
    /// elsewhere asks for `"Ctrl+S"`. (Words naming no key are never pressed.)
    pub fn keys(&mut self, written: &str) -> bool {
        crate::event::parse_keys(written).is_some_and(|(key, mods)| self.key(key, mods))
    }
    /// Text typed since the last run that no text box took. (If any is taken, the window is
    /// described once more, as for a key.)
    pub fn typed(&mut self) -> String {
        let (typed, rest): (Vec<Stroke>, Vec<Stroke>) = std::mem::take(&mut self.input.strokes).into_iter().partition(|s| matches!(s, Stroke::Text(_)));
        self.input.strokes = rest;
        self.again |= !typed.is_empty();
        typed.into_iter().filter_map(|s| if let Stroke::Text(text) = s { Some(text) } else { None }).collect()
    }

    /// The focused box; 0 for none.
    pub fn focus(&self) -> Id {
        self.focus
    }
    /// Focuses the box of this id (0 for none), scrolling it into view if needed.
    pub fn set_focus(&mut self, id: Id) {
        (self.focus, self.reveal, self.again) = (id, id != 0, true);
    }
    /// Tells the window that widget `id`, while focused, handles `Key::Tab` and `Shift+Tab`
    /// itself instead of cycling keyboard focus (for example, a terminal emulator or an
    /// autocomplete input).
    pub fn take_tab(&mut self, id: Id) {
        if id != 0 && self.focus == id {
            self.takes_tab = [id; 2];
        }
    }
    /// Selects all text in the box being typed into, or in the one
    /// [`set_focus`](Self::set_focus) is focusing: a box opening with a name to be typed over.
    pub fn select_all(&mut self) {
        (self.select_all, self.again) = (true, true);
    }
    /// Whether focus came by key (Tab, an arrow), not by a press: only then is the focus ring
    /// shown.
    pub fn focus_visible(&self) -> bool {
        self.focus_shown
    }
    /// Moves focus to the next focusable box, or the previous: what Tab does.
    #[cold]
    pub fn move_focus(&mut self, forward: bool) {
        let stops: Vec<Id> = self.stops().map(|(id, _)| id).collect();
        let count = stops.len();
        // From the focused box (or before the first, or after the last, with none), the next
        // Tab stop that way.
        let from = stops.iter().position(|id| *id == self.focus).unwrap_or(if forward { count.saturating_sub(1) } else { 0 });
        let left = self.rover(self.focus).map(|rover| rover.group);
        for step in 1..=count {
            let onto = stops[if forward { (from + step) % count } else { (from + 2 * count - step) % count }];
            if self.stops_at(onto, left) {
                (self.focus, self.focus_shown, self.reveal, self.again, self.input.tabbed) = (onto, true, true, true, Some(!forward));
                return;
            }
        }
    }
    /// Box `id` as a member of a roving group, if it is one.
    fn rover(&self, id: Id) -> Option<Rover> {
        self.rovers.iter().find(|rover| rover.id == id && id != 0).copied()
    }
    /// Whether Tab stops at box `id`, leaving group `left` (none from a box in no group): not
    /// in the group it leaves, and in another group only at that group's stop.
    fn stops_at(&self, id: Id, left: Option<u64>) -> bool {
        let Some(rover) = self.rover(id) else { return true };
        let group = || self.rovers.iter().filter(move |other| other.group == rover.group);
        let stop = group().find(|other| other.stop).or(group().next()).map_or(0, |other| other.id);
        Some(rover.group) != left && stop == id
    }
    /// The modifiers held when a mouse button last went down, or a key last pressed the focused
    /// box: what tells a click from a Control- or Shift-click.
    pub fn mods(&self) -> Mods {
        self.input.mods
    }
    /// Whether this key is down now: Space held while dragging. (Asked in a run, its release
    /// runs the interface again.)
    pub fn key_held(&mut self, key: Key) -> bool {
        self.input.held_asked = true;
        self.input.held.contains(&key)
    }
    /// Whether mouse `button` went down since the last run (for example [`Button::Back`] or
    /// [`Button::Forward`]). Automatically schedules another pass when true.
    pub fn button_pressed(&mut self, button: Button) -> bool {
        let hit = self.input.pressed[button as usize];
        self.again |= hit;
        hit
    }
    /// Whether mouse `button` is currently held down.
    #[must_use]
    pub fn button_down(&self, button: Button) -> bool {
        self.input.down[button as usize]
    }
}

/// The clipboard: text, pictures and files, out and in.
impl Ui {
    /// Puts text on the clipboard.
    pub fn copy(&mut self, text: &str) {
        self.clipboard.set(text);
    }
    /// The text on the clipboard, if any.
    pub fn clipboard(&mut self) -> Option<String> {
        self.clipboard.get()
    }
    /// Puts a picture on the clipboard: `width` pixels per row, rows from the top, each
    /// `0xAARRGGBB` (not premultiplied), as [`add_picture`](Self::add_picture) takes them.
    pub fn copy_picture(&mut self, width: usize, pixels: &[u32]) {
        crate::platform::hand_pictures_and_files();
        self.clipboard.set_picture(width, pixels);
    }
    /// The picture on the clipboard, if any: its width and pixels, ready for
    /// [`add_picture`](Self::add_picture).
    pub fn clipboard_picture(&mut self) -> Option<(usize, Vec<u32>)> {
        crate::platform::hand_pictures_and_files();
        self.clipboard.picture()
    }
    /// Puts files on the clipboard, for a file manager to paste.
    pub fn copy_files(&mut self, files: &[std::path::PathBuf]) {
        crate::platform::hand_pictures_and_files();
        self.clipboard.set_files(files);
    }
    /// The files on the clipboard: what was copied in a file manager.
    pub fn clipboard_files(&mut self) -> Vec<std::path::PathBuf> {
        crate::platform::hand_pictures_and_files();
        self.clipboard.files()
    }
}

/// Pictures, drawings, animations and meshes the app hands over, kept until it drops them.
impl Ui {
    /// Takes a picture in, to show with `picture`: `width` pixels per row, rows from the top,
    /// each `0xAARRGGBB`. Kept until [`drop_picture`](Self::drop_picture) or the window closes.
    #[doc(alias("image", "texture", "bitmap"))]
    pub fn add_picture(&mut self, width: usize, pixels: Vec<u32>) -> Picture {
        self.put_picture(width, Pixels::Owned(pixels))
    }
    /// Takes a caller-shared picture (`Arc<[u32]>`) in without copying its pixels: `width` pixels
    /// per row, rows from the top, each `0xAARRGGBB` straight alpha. Ideal for thumbnail or icon
    /// caches shared across windows or app state.
    pub fn add_shared_picture(&mut self, width: usize, pixels: std::sync::Arc<[u32]>) -> Picture {
        self.put_picture(width, Pixels::Shared(pixels))
    }
    fn put_picture(&mut self, width: usize, pixels: Pixels) -> Picture {
        Picture(self.pictures.put(Stored {
            width,
            pixels,
            version: 0,
            last_run: 0,
            smaller: Vec::new(),
            icon_images: Vec::new(),
            pick: Stored::pick_shown,
            #[cfg(all(feature = "video", feature = "gpu-draw", not(target_family = "wasm")))]
            frame: None,
        }))
    }
    /// Drops a picture: its pixels are freed, and where it still shows, nothing does. For apps
    /// whose pictures come and go (icons loaded as needed, a scrolled gallery): what is never
    /// dropped is kept while the window is open. Dropping an unshown picture (such as an off-screen
    /// LRU eviction) does not schedule an extra description pass.
    pub fn drop_picture(&mut self, picture: Picture) {
        if let Some(stored) = self.pictures.take(picture.0) {
            self.again |= stored.last_run == self.run_gen;
        }
        #[cfg(feature = "hdr")]
        self.light.maps.remove(&picture.0);
    }
    /// Takes a picture in from a file's bytes (`include_bytes!`, or read from disk): PNG, JPEG,
    /// GIF, WebP, BMP or ICO, told apart by their first bytes. (An animation's first frame.) An
    /// icon keeps all its images: its size is its largest's, and where shown smaller, the image
    /// made for that size shows, or the nearest larger. A photo is turned upright per its EXIF
    /// orientation, and with the feature `color-profiles` converted from its embedded colour
    /// profile; with the feature `hdr`, a PNG brighter than SDR white (PQ or HLG, by its `cICP`
    /// chunk) or an Ultra HDR JPEG (its gain map) is shown so on HDR screens. Nothing if none of
    /// these, or damaged.
    pub fn add_picture_file(&mut self, file: &[u8]) -> Option<Picture> {
        #[cfg(feature = "hdr")]
        if let Some((width, pixels, map)) = crate::hdr::read_picture(file) {
            let picture = self.add_picture(width, pixels);
            self.light.keep_map(picture, map);
            return Some(picture);
        }
        if let [0, 0, 1 | 2, 0, ..] = file {
            let mut images = crate::bmp::decode_icon_images(file)?;
            let (width, pixels) = images.remove(0);
            let icon_images = images.into_iter().map(|(width, pixels)| IconImage { width, pixels, smaller: Vec::new() }).collect();
            return Some(Picture(self.pictures.put(Stored {
                width,
                pixels: Pixels::Owned(pixels),
                version: 0,
                last_run: 0,
                smaller: Vec::new(),
                icon_images,
                pick: Stored::pick_shown,
                #[cfg(all(feature = "video", feature = "gpu-draw", not(target_family = "wasm")))]
                frame: None,
            })));
        }
        read_picture(file).map(|(width, pixels)| self.add_picture(width, pixels))
    }
    /// Takes an animation in from a GIF, APNG or animated WebP file's bytes, to show with
    /// `animation`: it plays from now on wherever shown, costing nothing elsewhere. Kept
    /// compressed until [`drop_animation`](Self::drop_animation) or the window closes. (A still
    /// file is a one-frame animation.) Nothing if none of these, or damaged from the first
    /// frame.
    #[doc(alias("gif", "animation"))]
    pub fn add_animation(&mut self, file: &[u8]) -> Option<crate::animation::Animation> {
        let mut anim = crate::animation::LoadedAnimation::read(file, usize::MAX)?;
        anim.since = self.now;
        self.shows.animation = Some(crate::animation::LoadedAnimation::shown);
        Some(crate::animation::Animation(self.animations.put(anim)))
    }
    /// Drops an animation: where it still shows, nothing does.
    pub fn drop_animation(&mut self, animation: crate::animation::Animation) {
        self.again |= self.animations.take(animation.0).is_some();
    }
    /// Takes a drawing in from SVG text (`include_str!`, or read from disk), to show with
    /// `drawing` at any size, sharp at any scale. Kept until
    /// [`drop_drawing`](Self::drop_drawing) or the window closes. Nothing if the text holds no
    /// drawing.
    pub fn add_drawing(&mut self, svg: &str) -> Option<crate::svg::Drawing> {
        self.shows.drawing = Some(crate::svg::ParsedDrawing::show);
        crate::svg::ParsedDrawing::read(svg).map(|parsed| crate::svg::Drawing(self.drawings.put(parsed)))
    }
    /// Drops a drawing: where it still shows, nothing does.
    pub fn drop_drawing(&mut self, drawing: crate::svg::Drawing) {
        self.again |= self.drawings.take(drawing.0).is_some();
    }
    /// A picture's size in pixels: width and height. (A box holding it is that many units
    /// unless sized otherwise.) Nothing for a dropped picture.
    pub fn picture_size(&self, picture: Picture) -> Option<(usize, usize)> {
        self.pictures.get(picture.0).map(|stored| (stored.width, stored.pixels.len() / stored.width.max(1)))
    }
    /// An animation's size in pixels: its canvas, which every frame is laid on. Nothing for a
    /// dropped one.
    pub fn animation_size(&self, animation: crate::animation::Animation) -> Option<(usize, usize)> {
        self.animations.get(animation.0).map(|anim| (anim.size()[0], anim.size()[1]))
    }
    /// A drawing's own size in units: its file's width and height, else its view box. Nothing
    /// for a dropped one.
    pub fn drawing_size(&self, drawing: crate::svg::Drawing) -> Option<[f32; 2]> {
        self.drawings.get(drawing.0).map(|kept| kept.size())
    }
    /// Takes a mesh in, to show in scenes ([`El::scene`](crate::El::scene)): its points, and
    /// its triangles as indices of their three corners. Kept until
    /// [`drop_mesh`](Self::drop_mesh) or the window closes. (A million triangles are fine.)
    pub fn add_mesh(&mut self, points: Vec<[f32; 3]>, triangles: Vec<[u32; 3]>) -> crate::scene::Mesh {
        self.scenes.add(points, triangles)
    }
    /// Drops a mesh: its memory is freed, and a scene still naming it shows the others without
    /// it.
    pub fn drop_mesh(&mut self, mesh: crate::scene::Mesh) {
        self.again |= self.scenes.let_go(mesh);
    }
    /// Replaces a mesh: wherever it shows, this one shows from now on.
    pub fn set_mesh(&mut self, mesh: crate::scene::Mesh, points: Vec<[f32; 3]>, triangles: Vec<[u32; 3]>) {
        self.scenes.set(mesh, points, triangles);
    }
    /// Gives a mesh a colour per point, in point order: its triangles are filled with those,
    /// blended from corner to corner.
    pub fn color_mesh(&mut self, mesh: crate::scene::Mesh, colors: Vec<Color>) {
        self.scenes.color(mesh, colors);
    }
    /// Sets UV texture coordinates per vertex (`[u, v]` in `0..=1`) on `mesh`, used when drawn
    /// with [`MeshInstance::textured`](crate::MeshInstance::textured).
    pub fn set_mesh_uvs(&mut self, mesh: crate::scene::Mesh, uvs: Vec<[f32; 2]>) {
        self.scenes.set_uvs(mesh, uvs);
    }
    /// Replaces a picture's pixels: wherever it shows, these show from now on.
    pub fn set_picture(&mut self, picture: Picture, width: usize, pixels: Vec<u32>) {
        self.replace_picture(picture, width, Pixels::Owned(pixels));
    }
    /// Replaces a picture's pixels with a caller-shared `Arc<[u32]>` without copying.
    pub fn set_shared_picture(&mut self, picture: Picture, width: usize, pixels: std::sync::Arc<[u32]>) {
        self.replace_picture(picture, width, Pixels::Shared(pixels));
    }
    fn replace_picture(&mut self, picture: Picture, width: usize, pixels: Pixels) {
        let Some(stored) = self.pictures.get_mut(picture.0) else { return };
        // (Only a size change invalidates the boxes so far.)
        self.again |= (width, pixels.len()) != (stored.width, stored.pixels.len());
        (stored.width, stored.pixels, stored.version) = (width, pixels, stored.version + 1);
        #[cfg(all(feature = "video", feature = "gpu-draw", not(target_family = "wasm")))]
        stored.frame.take();
        stored.smaller.clear();
        stored.icon_images.clear();
        #[cfg(feature = "hdr")]
        self.light.maps.remove(&picture.0);
    }
    /// Takes a video's frame left on the GPU in, as a picture: a GPU path that can read it
    /// draws it from there; the CPU reads it back.
    #[cfg(all(feature = "video", feature = "gpu-draw", not(target_family = "wasm")))]
    pub(crate) fn add_picture_texture(&mut self, frame: crate::video::FrameOnGpu) -> Picture {
        let picture = self.add_picture(frame.crop[2], vec![0; frame.crop[2] * frame.crop[3]]);
        self.set_picture_texture(picture, frame);
        picture
    }
    /// Shows a video's frame left on the GPU wherever this picture shows.
    #[cfg(all(feature = "video", feature = "gpu-draw", not(target_family = "wasm")))]
    pub(crate) fn set_picture_texture(&mut self, picture: Picture, frame: crate::video::FrameOnGpu) {
        let Some(stored) = self.pictures.get_mut(picture.0) else { return };
        let [_, _, width, height] = frame.crop;
        self.again |= (width, width * height) != (stored.width, stored.pixels.len());
        stored.pixels.as_owned_mut().resize(width * height, 0);
        (stored.width, stored.version, stored.frame) = (width, stored.version + 1, Some(frame));
        stored.smaller.clear();
    }
}

/// How text is written: its width, the text system, the language, the app's own fonts, and
/// emoji.
impl Ui {
    /// How wide `text` is on one line in this font, in units: for laying out by text. (Parts
    /// measure their own.)
    pub fn text_width(&mut self, text: &str, font: Font) -> f32 {
        self.text.measure(text, font, self.scale, None)
    }
    /// Writes all text with `text` from now on instead of the system's: with
    /// [`AppFonts`](crate::AppFonts), the app's own font files. Right-to-left text is reordered
    /// as for the system's text. (Once is enough: everything is laid out and drawn afresh.)
    pub fn set_text_system(&mut self, text: Box<dyn TextSystem>) {
        self.text = crate::bidi::ordered(text);
        self.write_afresh();
        self.each_window(Ui::write_afresh);
    }
    /// Writes text in this language from now on: the localized glyph forms fonts have for it (a
    /// Serbian б, a Japanese form of a Chinese character), where text is shaped (right-to-left
    /// text, Indic and Southeast Asian scripts, and the app's own fonts where it asked:
    /// [`AppFonts::language`](crate::AppFonts::language)). Starts as
    /// [`Language::of_the_system()`](crate::Language::of_the_system).
    pub fn set_language(&mut self, language: crate::scripts::Language) {
        self.text.set_language(language);
        self.write_afresh();
        self.each_window(Ui::write_afresh);
    }
    /// Writes all text with the app's own font files from now on. Characters they lack (another
    /// script, emoji) still come from the system's text, in a window. (Once is enough, as for
    /// [`set_text_system`](Self::set_text_system).)
    pub fn set_fonts(&mut self, fonts: crate::font_file::AppFonts) {
        self.wrap_text_system(|before| Box::new(fonts.fallback(before)));
    }
    /// Draws emoji with the app's own font instead of the system's: the same on every system,
    /// with or without the feature `emoji`. What it lacks is drawn as before. (Once is enough,
    /// as for [`set_text_system`](Self::set_text_system); call it after that.)
    pub fn set_emoji(&mut self, font: crate::font_file::FontFile) {
        self.wrap_text_system(|before| Box::new(crate::emoji::Emoji::around(before).with(font)));
    }
    /// Draws emoji in every format fonts have: also `COLR` version 1 (gradients, transforms,
    /// compositing) and SVG glyphs, besides flat colour layers and bitmaps. On Windows 11 the
    /// system's emoji then look as Windows draws them, in colour, with or without the feature
    /// `emoji`. That code is only in a program that calls this (or
    /// [`set_emoji`](Self::set_emoji), whose font is drawn so anyway). (Once is enough, as for
    /// [`set_text_system`](Self::set_text_system); call it before
    /// [`set_emoji`](Self::set_emoji).)
    pub fn emoji_in_full(&mut self) {
        self.wrap_text_system(|before| Box::new(crate::emoji::Emoji::around(before).in_full()));
    }
    /// Writes all text from now on with what `wrap` makes of the text system in use.
    fn wrap_text_system(&mut self, wrap: impl FnOnce(Box<dyn TextSystem>) -> Box<dyn TextSystem>) {
        let before = std::mem::replace(&mut self.text, Box::new(crate::text::BuiltInFont));
        self.set_text_system(wrap(before));
    }
    /// Forgets all text sizes and drawing: everything is written again.
    fn write_afresh(&mut self) {
        self.tree.forget_sizes();
        self.marks.clear();
        self.memo.clear();
        (self.stale, self.again) = (true, true);
    }
}

/// The window: its title, staying on top, coming to the front, and closing.
impl Ui {
    /// Asks the window to take a new title.
    pub fn set_title(&mut self, title: &str) {
        self.title = Some(title.into());
    }
    /// Asks to close the window; the program goes on after `taut::run`.
    pub fn quit(&mut self) {
        self.quit = true;
    }
    /// Asks the window to stay above other programs' windows, or to stop.
    pub fn set_on_top(&mut self, on: bool) {
        self.on_top = Some(on);
    }
    /// Asks the window to come to the front with focus, restored if minimized: what an app does
    /// when started a second time and told so in its first instance.
    pub fn bring_to_front(&mut self) {
        self.forward = true;
    }
    /// Whether this window has keyboard focus.
    pub fn window_focused(&self) -> bool {
        self.window_focused
    }
    /// Whether this window is minimized. (Work done only to show something can wait.)
    pub fn window_minimized(&self) -> bool {
        self.hidden
    }
}

/// Popups: boxes opened from another that lie over everything (menus, popovers, dropdowns).
impl Ui {
    /// Opens floating box `id` against `anchor`: the `rect` of the button that opens it, or an
    /// empty rectangle at the pointer. Opened from inside a popup, both stay open; from
    /// anywhere else, it replaces any other.
    pub fn open_popup(&mut self, id: Id, anchor: Rect) {
        self.pop_up(id, anchor, false);
    }
    /// The same, `beside` its box or under it.
    pub(crate) fn pop_up(&mut self, id: Id, anchor: Rect, beside: bool) {
        self.popups.truncate(self.depth());
        self.popups.push(Popup { id, anchor, back: self.focus, beside, bar: false, hover_opened: false, backdrop: 0 });
        self.again = true;
    }
    /// Records `trigger` as opening popup `popup` so clicking it while another popup is open
    /// switches directly instead of requiring two clicks.
    #[inline]
    pub(crate) fn register_popup_trigger(&mut self, trigger: Id, popup: Id) {
        if self.popup_triggers.last() != Some(&(trigger, popup)) {
            self.popup_triggers.push((trigger, popup));
        }
    }
    /// The topmost sensing box at `p` strictly beneath layer `backdrop` (0 for none).
    #[cold]
    fn hit_under(&self, backdrop: Id, p: Point) -> (Id, Id) {
        let Some((first, _)) = self.visible_boxes.layers.iter().rev().find(|(_, id)| *id == backdrop) else {
            return (0, 0);
        };
        let at = self.visible_boxes.hits[..*first].iter().rposition(|(_, r)| r.contains(p));
        let hot = at.map_or(0, |at| self.visible_boxes.hits[at].0);
        let layer = at.and_then(|at| self.visible_boxes.layers.iter().rev().find(|(start, _)| *start <= at)).map_or(0, |(_, id)| *id);
        (hot, layer)
    }
    /// If a left press landed on an open popup's backdrop directly over a different popup
    /// trigger, closes the open popup and routes `hot` and focus to that trigger so it opens in
    /// one click.
    #[cold]
    fn switch_popup_on_press(&mut self) {
        if self.input.pressed[1] {
            return;
        }
        let Some(first) = self.popups.first().copied() else { return };
        if first.backdrop == 0 || self.hot != first.backdrop {
            return;
        }
        let Some(at) = self.input.pointer else { return };
        let (under, under_layer) = self.hit_under(first.backdrop, at);
        if under == 0 || !self.popup_triggers.iter().any(|&(trigger, popup)| trigger == under && popup != first.id) {
            return;
        }
        self.close_popup();
        (self.hot, self.hot_layer) = (under, under_layer);
        let focusable = self.reached.iter().any(|(_, stop, _)| *stop == under);
        (self.focus, self.focus_shown) = (if focusable { under } else { 0 }, false);
    }
    /// Closes the open popup and every popup opened from it.
    pub fn close_popup(&mut self) {
        self.close_popups(0);
    }
    /// Closes the popups this many deep or deeper.
    pub(crate) fn close_popups(&mut self, from: usize) {
        let Some(first) = self.popups.get(from) else { return };
        (self.focus, self.again) = (first.back, true);
        self.popups.truncate(from);
    }
    /// The box the last opened popup was placed against.
    pub fn popup_anchor(&self) -> Option<Rect> {
        self.popups.last().map(|p| p.anchor)
    }
    /// Starts floating box `id` if open, and says whether it is. When it is, describe its
    /// content (usually one box) and [`close`](Self::close) it. A press outside closes every
    /// popup (and goes no further); Escape closes the last.
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn popup(&mut self, id: Id) -> bool {
        self.register_popup_trigger(id, id);
        let Some(depth) = self.popups.iter().position(|p| p.id == id) else { return false };
        let Popup { anchor, beside, hover_opened, .. } = self.popups[depth];
        if depth + 1 == self.popups.len() && self.key(Key::Escape, Mods::NONE) {
            self.close_popups(depth);
            return false;
        }
        // Only the first of a chain keeps the pointer: under a submenu, its parent menu can
        // still be reached.
        let anchor_kind = if beside { Anchor::Beside(anchor) } else { Anchor::Under(anchor, false) };
        let around = self.layer(id ^ POPUP, anchor_kind, depth == 0, Color::NONE);
        if depth == 0 {
            self.popups[0].backdrop = id ^ POPUP;
            if hover_opened && !self.input.pointer.is_some_and(|at| anchor.contains(at)) {
                self.popups[0].hover_opened = false;
            }
        }
        if let Some(layer) = self.layers.last_mut() {
            (layer.keys, layer.depth) = (true, depth as u32 + 1);
        }
        if around.hovered && (self.input.pressed[0] || self.input.pressed[1]) {
            let keep = self.input.pressed[0] && !self.input.pressed[1] && hover_opened && self.input.pointer.is_some_and(|at| anchor.contains(at));
            if keep {
                self.popups[depth].hover_opened = false;
            } else {
                self.close_popup();
            }
        }
        true
    }

    /// Runs `body` inside floating popup `id` while it is open, closing the popup layer
    /// automatically when `body` returns. Returns `None` while the popup is closed.
    #[inline]
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn popup_with<R>(&mut self, id: Id, body: impl FnOnce(&mut Self) -> R) -> Option<R> {
        if !self.popup(id) {
            return None;
        }
        self.join_next = false;
        let out = body(self);
        self.close();
        Some(out)
    }

    /// Starts a layer over the page and every earlier layer, placed as `anchor` says. One that
    /// `blocks` keeps pointer and keyboard from what is under it, and the result then says what
    /// the pointer does beside it. The next box opened is the floating content; closing it
    /// closes the layer.
    #[cfg_attr(debug_assertions, track_caller)]
    pub(crate) fn layer(&mut self, id: Id, anchor: Anchor, blocks: bool, fill: Color) -> Response {
        let response = if blocks { self.interact(id) } else { Response { id, ..Default::default() } };
        let align = if matches!(anchor, Anchor::Middle) { Align::Center } else { Align::Start };
        let frame = Frame { flow: Flow::Stack, along: align, across: align, senses: blocks, ..Default::default() };
        self.root(Spec { id, fill, frame, ..Default::default() }, anchor, blocks);
        self.join_next = true;
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Length;
    use crate::platform::LocalClipboard;
    use crate::preferences::Preferences;
    use crate::surface::Surface;
    use crate::text::BuiltInFont;

    fn test_ui(w: f32, h: f32) -> Ui {
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w, h }, 1.0);
        ui
    }

    #[test]
    fn ui_channel_delivers_background_messages() {
        let ui = test_ui(200.0, 120.0);
        let (tx, rx) = ui.channel::<i32>();
        let worker = std::thread::spawn(move || {
            tx.send(10);
            tx.send_many([20, 30]);
        });
        worker.join().unwrap();
        assert_eq!(rx.drain(), vec![10, 20, 30]);
        assert!(rx.is_empty());
    }

    #[test]
    fn memo_skips_closure_and_layout_on_hit() {
        let mut ui = test_ui(320.0, 200.0);
        let mut calls = 0usize;
        let run_frame = |ui: &mut Ui, calls: &mut usize, counter: usize| {
            ui.run(&mut |ui| {
                ui.column().pad(8.0).gap(6.0).open();
                ui.memo("static-panel", |ui| {
                    *calls += 1;
                    let panel = ui.theme.panel;
                    ui.column().pad(6.0).gap(4.0).fill(panel).radius(6.0).open();
                    ui.label("Cached heading");
                    ui.label("Cached body line");
                    let _ = ui.button("Cached action");
                    ui.close();
                });
                ui.label(&format!("Outside counter: {counter}"));
                ui.close();
            });
        };

        // Frame 1: cold miss builds and lays out the panel.
        run_frame(&mut ui, &mut calls, 0);
        assert_eq!(calls, 1);
        let key_after_miss = ui.layout_key;

        // Frame 2: identical state with pointer outside hits memo AND skips relayout!
        ui.event(Event::Move(pt(300.0, 190.0)));
        run_frame(&mut ui, &mut calls, 0);
        assert_eq!(calls, 1, "memoized closure must be skipped on hit");
        assert_eq!(ui.layout_key, key_after_miss, "layout_key must match between miss and hit");
        assert!(!ui.boxes_moved, "layout-skip fast path must trigger on memo hit");

        // Frame 3: sibling state outside memo changes; memoized panel STILL hits!
        run_frame(&mut ui, &mut calls, 1);
        assert_eq!(calls, 1, "unrelated sibling change must not invalidate memo");
    }

    #[test]
    fn memo_reruns_on_key_change_pointer_and_focus() {
        let mut ui = test_ui(320.0, 220.0);
        let mut key = 1u64;
        let mut calls = 0usize;
        let mut panel_rect = Rect::EMPTY;
        let mut button_id: Id = 0;

        let run_frame = |ui: &mut Ui, key: u64, calls: &mut usize, panel_rect: &mut Rect, button_id: &mut Id| {
            ui.run(&mut |ui| {
                ui.column().pad(10.0).gap(8.0).open();
                ui.memo(key, |ui| {
                    *calls += 1;
                    let panel = ui.theme.panel;
                    let r = ui.column().size(140.0, 80.0).pad(6.0).fill(panel).sense().open();
                    if !r.rect.is_empty() {
                        *panel_rect = r.rect;
                    }
                    let btn = ui.button("Inside");
                    *button_id = btn.id;
                    ui.close();
                });
                let _ = ui.button("Outside");
                ui.close();
            });
        };

        // Frame 1 (miss) + Frame 2 (hit with pointer far away).
        ui.event(Event::Move(pt(280.0, 200.0)));
        run_frame(&mut ui, key, &mut calls, &mut panel_rect, &mut button_id);
        assert_eq!(calls, 1);
        run_frame(&mut ui, key, &mut calls, &mut panel_rect, &mut button_id);
        assert_eq!(calls, 1);
        assert_ne!(button_id, 0);

        // Key change forces a miss, then stabilizes on hit again.
        key = 2;
        run_frame(&mut ui, key, &mut calls, &mut panel_rect, &mut button_id);
        assert_eq!(calls, 2);
        run_frame(&mut ui, key, &mut calls, &mut panel_rect, &mut button_id);
        assert_eq!(calls, 2);

        // Pointer enters the memoized panel -> must rerun live.
        let inside = pt(40.0, 40.0);
        ui.event(Event::Move(inside));
        run_frame(&mut ui, key, &mut calls, &mut panel_rect, &mut button_id);
        assert!(calls >= 3, "pointer entering cached rect must trigger miss");
        let after_enter = calls;

        // Pointer leaves the memoized panel -> must rerun live once so hover clears, then hit.
        ui.event(Event::Move(pt(280.0, 200.0)));
        run_frame(&mut ui, key, &mut calls, &mut panel_rect, &mut button_id);
        assert!(calls > after_enter, "pointer leaving cached rect must rerun to clear hover");
        let after_leave = calls;
        run_frame(&mut ui, key, &mut calls, &mut panel_rect, &mut button_id);
        assert_eq!(calls, after_leave, "panel should hit again after pointer left");

        // Focusing a widget inside the memoized panel must rerun live, and losing focus reruns once.
        ui.set_focus(button_id);
        run_frame(&mut ui, key, &mut calls, &mut panel_rect, &mut button_id);
        assert!(calls > after_leave, "focus inside memo must trigger miss");
        let after_focus = calls;
        ui.set_focus(0);
        run_frame(&mut ui, key, &mut calls, &mut panel_rect, &mut button_id);
        assert!(calls > after_focus, "focus leaving memo must trigger one live rebuild");
        let after_blur = calls;
        run_frame(&mut ui, key, &mut calls, &mut panel_rect, &mut button_id);
        assert_eq!(calls, after_blur, "panel should hit again once focus left");
    }

    #[test]
    fn memo_hit_renders_pixel_identical_to_unmemoized_rich_subtree() {
        fn rich_panel(ui: &mut Ui) {
            let t = ui.theme;
            ui.column().pad(12.0).gap(8.0).fill(t.panel).radius(10.0).border(t.line_strong, 1.5).shadow(8.0).open();
            ui.row().gap(8.0).pad(6.0).gradient_across(Color::rgb(0x224466), Color::rgb(0x553377)).radius(6.0).open();
            ui.label("Memoized Header");
            ui.spacer();
            let _ = ui.button("Apply");
            ui.close();
            ui.row().gap(6.0).open();
            ui.el().size(48.0, 28.0).fill(t.accent).radii([8.0, 2.0, 8.0, 2.0]).show();
            ui.el().w(Length::Grow(1.0)).pad(4.0).border_sides(t.line, Insets::xy(2.0, 1.0)).text("Wrapped rich body text inside a memoized card.", t.font, t.text).wrap().show();
            ui.close();
            ui.close();
        }

        let mut plain = test_ui(320.0, 220.0);
        plain.run(&mut |ui| {
            ui.column().pad(10.0).open();
            rich_panel(ui);
            ui.close();
        });
        let expected = Surface::draw(&mut plain, 1024).pixels;

        let mut memoized = test_ui(320.0, 220.0);
        let mut calls = 0usize;
        let run_memo = |ui: &mut Ui, calls: &mut usize| {
            ui.run(&mut |ui| {
                ui.column().pad(10.0).open();
                ui.memo(42u64, |ui| {
                    *calls += 1;
                    rich_panel(ui);
                });
                ui.close();
            });
        };
        // Frame 1: miss; Frame 2: hit (closure skipped).
        run_memo(&mut memoized, &mut calls);
        assert_eq!(calls, 1);
        run_memo(&mut memoized, &mut calls);
        assert_eq!(calls, 1, "second frame must be a memo hit");
        let actual = Surface::draw(&mut memoized, 1024).pixels;

        assert_eq!(actual, expected, "memo hit frame must render pixel-for-pixel identical to unmemoized subtree");
    }

    #[test]
    fn smooth_scroll_glides_settles_and_respects_reduced_motion() {
        let mut ui = test_ui(200.0, 120.0);
        assert!(!ui.smooth_scroll(), "smooth scroll defaults to off for deterministic headless tests");
        ui.set_smooth_scroll(true);
        assert!(ui.smooth_scroll());
        ui.set_refresh_hz(60.0);
        let step = ui.frame_period();

        let run_scroll = |ui: &mut Ui| {
            let mut offset = 0.0f32;
            ui.run(&mut |ui| {
                let r = ui.column().size(180.0, 100.0).scroll().open();
                offset = ui.scroll_state(&r).offset[1];
                ui.el().size(160.0, 800.0).show();
                ui.close();
            });
            offset
        };

        // Initial layout and pointer over the scroll box.
        ui.set_time(Duration::ZERO);
        let _ = run_scroll(&mut ui);
        ui.event(Event::Move(pt(40.0, 40.0)));
        ui.event(Event::Wheel(0.0, 120.0));
        let scroll_offset = run_scroll(&mut ui);

        // Immediately on the wheel frame itself, smooth scroll moves by one frame_period (zero
        // 1-frame startup lag) and schedules the next frame at frame_period().
        assert!(scroll_offset > 10.0 && scroll_offset < 110.0, "wheel frame must move immediately, got {scroll_offset}");
        assert_eq!(ui.wake_in(), Some(step), "active glide wakes at frame_period()");

        // Advance one frame_period: offset advances further toward 120.0 and keeps waking.
        let mut now = step;
        ui.set_time(now);
        let first_frame = scroll_offset;
        let mut scroll_offset = run_scroll(&mut ui);
        assert!(scroll_offset > first_frame && scroll_offset < 115.0, "mid-glide offset was {scroll_offset}");
        assert_eq!(ui.wake_in(), Some(step));

        // Keep stepping until settled; once settled it must snap cleanly to 120.0 with wake_in() == None.
        for _ in 0..60 {
            if ui.wake_in().is_none() {
                break;
            }
            now += step;
            ui.set_time(now);
            scroll_offset = run_scroll(&mut ui);
        }
        assert_eq!(scroll_offset, 120.0, "glide must snap to exact target");
        assert_eq!(ui.wake_in(), None, "settled glide must stop waking (0% idle CPU)");

        // Under reduced_motion, wheel snaps immediately with no follow-up wakeups.
        ui.set_preferences(Preferences { reduced_motion: true, ..Preferences::default() });
        ui.event(Event::Wheel(0.0, 80.0));
        let scroll_offset = run_scroll(&mut ui);
        assert_eq!(scroll_offset, 200.0, "reduced_motion must snap immediately");
        assert_eq!(ui.wake_in(), None, "reduced_motion must schedule no glide wakeups");
    }

    #[test]
    fn popup_with_and_with_enabled_scope_cleanly() {
        let mut ui = test_ui(240.0, 160.0);
        ui.set_screen_reader(true);
        let mut inner_ran = false;
        ui.run(&mut |ui| {
            let pop = ui.id("pop");
            let anchor = ui.button("Open").rect;
            ui.open_popup(pop, anchor);
            let out = ui.popup_with(pop, |ui| {
                ui.column().open();
                ui.label("Inside popup");
                ui.close();
                42
            });
            assert_eq!(out, Some(42));
            inner_ran = true;
            let disabled_state = ui.with_enabled(false, |ui| {
                assert!(!ui.enabled);
                ui.button("Disabled")
            });
            assert!(ui.enabled);
            assert_ne!(disabled_state.id, 0);
        });
        assert!(inner_ran);
        assert!(ui.visible_access_nodes().iter().any(|n| n.name == "Inside popup"));
        assert!(ui.visible_access_nodes().iter().any(|n| n.name == "Disabled" && !n.enabled));
    }

    #[test]
    fn shared_pictures_smart_drop_middle_click_back_forward_and_native_handle() {
        use std::sync::Arc;
        let mut ui = test_ui(240.0, 160.0);
        // Public refresh rate setter clamps safely and updates frame_period.
        ui.set_refresh_hz(240.0);
        assert_eq!(ui.refresh_hz(), 240.0);
        assert_eq!(ui.frame_period(), Duration::from_micros(4_167));
        ui.set_refresh_hz(f32::NAN);
        assert_eq!(ui.refresh_hz(), 240.0);

        // Native window handle round-trip.
        assert_eq!(ui.native_window_handle(), None);
        ui.set_native_window_handle(Some(0x1234));
        assert_eq!(ui.native_window_handle(), Some(0x1234));
        ui.set_native_window_handle(Some(0));
        assert_eq!(ui.native_window_handle(), None);

        // Shared Arc<[u32]> picture works with zero extra copy and set_shared_picture updates it.
        let shared: Arc<[u32]> = Arc::from(vec![0xffff_0000; 4]);
        let pic = ui.add_shared_picture(2, Arc::clone(&shared));
        assert_eq!(Arc::strong_count(&shared), 2);
        assert_eq!(ui.picture_size(pic), Some((2, 2)));
        let unused_pic = ui.add_shared_picture(2, Arc::clone(&shared));
        assert_eq!(Arc::strong_count(&shared), 3);

        // Dropping an unshown picture inside describe must NOT set `again` (no wasted 2nd pass).
        let mut passes = 0u32;
        let mut drop_unused = true;
        ui.run(&mut |ui| {
            passes += 1;
            ui.el().picture(pic).show();
            if std::mem::take(&mut drop_unused) {
                ui.drop_picture(unused_pic);
            }
        });
        assert_eq!(passes, 1, "evicting an off-screen picture must not trigger a double describe");
        assert_eq!(Arc::strong_count(&shared), 2);

        // Dropping a picture THAT WAS drawn in the current pass MUST schedule a rerun.
        passes = 0;
        let mut drop_live = true;
        ui.run(&mut |ui| {
            passes += 1;
            ui.el().picture(pic).show();
            if std::mem::take(&mut drop_live) {
                ui.drop_picture(pic);
            }
        });
        assert!(passes >= 2, "dropping a live drawn picture must rerun to clear it");
        assert_eq!(Arc::strong_count(&shared), 1);

        // Response::middle_clicked and Button::Back / Button::Forward work cleanly.
        let mut hits = [0u32; 3];
        let mut btn_rect = Rect::EMPTY;
        let run_step = |ui: &mut Ui, btn_rect: &mut Rect, hits: &mut [u32; 3]| {
            ui.run(&mut |ui| {
                let r = ui.button("Tab");
                *btn_rect = r.rect;
                hits[0] += r.middle_clicked as u32;
                hits[1] += ui.button_pressed(Button::Back) as u32;
                hits[2] += ui.button_pressed(Button::Forward) as u32;
            });
        };
        run_step(&mut ui, &mut btn_rect, &mut hits);
        let center = pt(btn_rect.x + btn_rect.w / 2.0, btn_rect.y + btn_rect.h / 2.0);
        ui.event(Event::Move(center));
        ui.event(Event::Press(Button::Middle, Mods::NONE));
        run_step(&mut ui, &mut btn_rect, &mut hits);
        assert_eq!(hits[0], 1);
        ui.event(Event::Release(Button::Middle));
        ui.event(Event::Press(Button::Back, Mods::NONE));
        assert!(ui.button_down(Button::Back));
        run_step(&mut ui, &mut btn_rect, &mut hits);
        assert_eq!(hits[1], 1);
        ui.event(Event::Release(Button::Back));
        ui.event(Event::Press(Button::Forward, Mods::NONE));
        run_step(&mut ui, &mut btn_rect, &mut hits);
        assert_eq!(hits[2], 1);
    }

    #[test]
    fn take_tab_delivers_tab_and_shift_tab_without_losing_focus() {
        let mut ui = test_ui(320.0, 160.0);
        let mut ids = [0u64; 2];
        let mut got = [0u32; 2];
        let run_frame = |ui: &mut Ui, claim: bool, ids: &mut [Id; 2], got: &mut [u32; 2]| {
            ui.run(&mut |ui| {
                ui.column().pad(8.0).gap(6.0).open();
                let r = ui.el().key("term").size(200.0, 40.0).sense().focusable().show();
                ids[0] = r.id;
                if claim {
                    ui.take_tab(r.id);
                }
                if r.focused {
                    got[0] += ui.key(Key::Tab, Mods::NONE) as u32;
                    got[1] += ui.key(Key::Tab, Mods::SHIFT) as u32;
                }
                let sibling = ui.el().key("other").size(200.0, 40.0).sense().focusable().show();
                ids[1] = sibling.id;
                // An unfocused sibling calling `take_tab` must not clobber the focused widget.
                ui.take_tab(sibling.id);
                ui.close();
            });
        };

        run_frame(&mut ui, true, &mut ids, &mut got);
        assert_ne!(ids[0], 0);
        assert_ne!(ids[1], 0);
        ui.set_focus(ids[0]);
        run_frame(&mut ui, true, &mut ids, &mut got);
        assert_eq!(ui.focus(), ids[0]);

        // Tab and Shift+Tab go straight to the custom widget without moving focus.
        ui.event(Event::Key(Key::Tab, Mods::NONE));
        run_frame(&mut ui, true, &mut ids, &mut got);
        assert_eq!(ui.focus(), ids[0], "Tab must stay on custom widget");
        assert_eq!(got, [1, 0]);

        ui.event(Event::Key(Key::Tab, Mods::SHIFT));
        run_frame(&mut ui, true, &mut ids, &mut got);
        assert_eq!(ui.focus(), ids[0], "Shift+Tab must stay on custom widget");
        assert_eq!(got, [1, 1]);

        // Once the widget stops calling `take_tab`, Tab cycles focus to the sibling again.
        run_frame(&mut ui, false, &mut ids, &mut got);
        ui.event(Event::Key(Key::Tab, Mods::NONE));
        run_frame(&mut ui, false, &mut ids, &mut got);
        assert_eq!(ui.focus(), ids[1], "without take_tab, Tab moves focus to sibling");
        assert_eq!(got, [1, 1]);
    }
}
