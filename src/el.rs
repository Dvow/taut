//! Box builder. [`ui.el()`](Ui::el) starts a box, each method sets one property, and `open()`
//! or `show()` adds it to the window:
//!
//! ```ignore
//! ui.el().size(16.0, 16.0).radius(4.0).fill(t.accent).show();
//! ```
//!
//! A box is built in place and pushed in one piece: each property costs a few stores, and
//! nothing is looked up.
use crate::accessibility::Role;
use crate::color::Color;
use crate::event::Cursor;
use crate::geom::{Corners, Insets, Rect};
pub(crate) use crate::id::ID_INIT;
use crate::id::{Id, fold, hash, mix, stir};
use crate::layout::{
    Align, BoxTransform, Content, EXTRA_BORDERS, EXTRA_RADII, EXTRA_SHADOW, EXTRA_TRANSFORM, FROZEN, FROZEN_BOTTOM, FROZEN_TOP, Flow, Frame, Length, Part, Placement, STICKY_X, STICKY_Y, Shadow, Spec,
};
use crate::path::Path;
use crate::pen::{self, Inked, Paint, Pen};
use crate::scene::{Camera, MeshInstance};
use crate::text::Font;
use crate::ui::{Icon, Open, Picture, Response, Ui};
use std::hash::Hash;

/// A box being built. Each method sets one property.
#[must_use = "a box is only in the window once it is opened or shown"]
pub struct El<'a> {
    ui: &'a mut Ui,
    /// The properties set so far.
    spec: Spec,
    /// A hash of everything layout reads, updated as properties are set. (With constant
    /// arguments the compiler computes it ahead, so detecting layout changes costs nothing.)
    sum: u64,
    key: Option<u64>,
}

/// The run hash's marker for a closed box, and for the line gap of the next box, beside it.
const CLOSED: u64 = 0x636c_6f73_6564;
const LINE_GAP: u64 = 0x6c69_6e65_0000_0000;

/// Grows a vector out of line so every push site stays compact and LLVM writes `Spec` straight
/// into the vector without a stack copy.
#[cold]
#[inline(never)]
fn grow<T>(vec: &mut Vec<T>) {
    vec.reserve(1);
}

/// Change in a frame hash when `part` moves from `was` to `now`.
#[inline(always)]
const fn diff(part: Part, was: u64, now: u64) -> u64 {
    mix(part as u64, was) ^ mix(part as u64, now)
}

/// Whether the next child in `around` must go through `fit_in` (disabled, virtual row, or table cell).
#[inline(always)]
fn needs_fit(enabled: bool, around: &Open) -> bool {
    (!enabled) | (around.row > 0.0) | (around.cells && around.columns[0].saturating_add(around.children) < around.columns[1])
}

/// Inline byte-slice equality for short labels (`<= 32` bytes), avoiding a `memcmp` call on
/// every text widget in a large list.
#[inline(always)]
fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    let n = a.len();
    let w4 = |i: usize| u32::from_ne_bytes(a[i..i + 4].try_into().unwrap()) == u32::from_ne_bytes(b[i..i + 4].try_into().unwrap());
    let w8 = |i: usize| u64::from_ne_bytes(a[i..i + 8].try_into().unwrap()) == u64::from_ne_bytes(b[i..i + 8].try_into().unwrap());
    if n <= 8 {
        if n >= 4 {
            return w4(0) && w4(n - 4);
        }
        return n == 0 || (a[0] == b[0] && a[n - 1] == b[n - 1] && a[n >> 1] == b[n >> 1]);
    }
    if n <= 16 {
        return w8(0) && w8(n - 8);
    }
    if n <= 32 {
        return w8(0) && w8(8) && w8(n - 16) && w8(n - 8);
    }
    a == b
}

/// Boxes: adding, opening and closing them; and their ids.
impl Ui {
    /// A new box. Set its properties, then `open` it to add children, or `show` it empty.
    #[inline]
    #[doc(alias("widget", "element", "container"))]
    pub fn el(&mut self) -> El<'_> {
        El { ui: self, spec: Spec::default(), sum: 0, key: None }
    }
    /// A box laying out its children left to right, vertically centred.
    #[inline]
    pub fn row(&mut self) -> El<'_> {
        self.el().flow(Flow::Row).align(Align::Start, Align::Center)
    }
    /// A box laying out its children top to bottom, at its full width.
    #[inline]
    pub fn column(&mut self) -> El<'_> {
        self.el().flow(Flow::Column).align(Align::Start, Align::Spread)
    }
    /// A box laying out its children left to right, wrapping to a new line when out of width:
    /// tags, toolbar buttons, thumbnails. (It wraps at the width it is given: a column's, or in
    /// a row, a set width or `grow`.)
    #[inline]
    pub fn wrapping_row(&mut self) -> El<'_> {
        self.el().flow(Flow::Wrap).align(Align::Start, Align::Center)
    }
    /// A box laying out its children in this many columns, row by row: a form, a table.
    #[inline]
    pub fn grid(&mut self, columns: u16) -> El<'_> {
        self.el().flow(Flow::Grid(columns))
    }
    /// Empty space taking whatever is left: pushes what follows to the far end.
    #[inline]
    pub fn spacer(&mut self) {
        self.add_spacer();
    }

    /// Closes the last opened box: what is described next goes after it, not in it.
    ///
    /// # Panics
    ///
    /// With debug assertions, if no box is open (one more close than opens). The panic names
    /// the app's line. In release builds the extra close does nothing.
    #[inline]
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn close(&mut self) {
        // With only a second window itself left open, this ends that window.
        if self.open.len() <= 1 {
            self.close_window();
            return;
        }
        let end = self.tree.specs.len() as u32;
        let Some(closed) = self.open.pop() else { return };
        self.tree.specs[closed.at as usize].end = end;
        self.layout_key = fold(self.layout_key, CLOSED);
        if closed.with_parent {
            self.close_joined(end);
        }
    }
    #[cold]
    #[inline(never)]
    #[cfg_attr(debug_assertions, track_caller)]
    fn close_window(&mut self) {
        debug_assert!(self.first.is_some(), "ui.close() at {} closes no box: every box this run opened was closed already", std::panic::Location::caller());
        self.end_window();
    }
    #[cold]
    #[inline(never)]
    fn close_joined(&mut self, end: u32) {
        while self.open.len() > 1 {
            let Some(closed) = self.open.pop() else { return };
            self.tree.specs[closed.at as usize].end = end;
            self.layout_key = fold(self.layout_key, CLOSED);
            if !closed.with_parent {
                return;
            }
        }
    }

    /// Appends a piece of text to this run's text; returns its range there.
    #[inline(always)]
    fn keep(&mut self, text: &str) -> [u32; 2] {
        let (start, len) = (self.text_said, text.len());
        let end = start + len;
        let bytes = self.tree.strings.as_bytes();
        // While this run repeats the last one's text in the same places, it is there already:
        // nothing is written, and its width is known. From the first piece that differs, the
        // rest is written again.
        if !(self.same_text && end <= bytes.len() && same_bytes(&bytes[start..end], text.as_bytes())) {
            self.keep_changed(start, text);
        }
        self.text_said = end;
        // Piece boundaries matter to layout too: "1" and "23" are other boxes than "12" and
        // "3".
        self.layout_key = fold(self.layout_key, len as u64);
        [start as u32, end as u32]
    }
    /// Writes a text piece that differed from last run's, from `start` on.
    #[cold]
    #[inline(never)]
    fn keep_changed(&mut self, start: usize, text: &str) {
        self.same_text = false;
        self.tree.strings.truncate(start);
        self.tree.strings.push_str(text);
    }

    /// Records `icon` in `self.icons`, reusing the previous slot when the same icon repeats.
    #[inline(always)]
    fn keep_icon(&mut self, icon: Icon) -> u32 {
        if let Some(last) = self.icons.last()
            && last.path.as_ptr() == icon.path.as_ptr()
            && last.path.len() == icon.path.len()
            && last.view.to_bits() == icon.view.to_bits()
            && last.stroke.to_bits() == icon.stroke.to_bits()
        {
            return self.icons.len() as u32 - 1;
        }
        self.icons.push(icon);
        self.icons.len() as u32 - 1
    }

    /// The id the next box here will get, to ask about it before it is made.
    #[inline]
    pub fn next_id(&self) -> Id {
        self.id_for(None)
    }
    /// The id a box with this key will get here.
    pub fn id(&self, key: impl Hash) -> Id {
        self.id_for(Some(hash(key)))
    }
    /// Begins an id scope keyed by `key` inside the current box: sibling counts inside the scope
    /// start at 0 and cannot shift the ids of boxes described after [`Ui::pop_id`].
    pub fn push_id(&mut self, key: impl Hash) {
        let depth = self.open.len();
        let Some(around) = self.open.last_mut() else { return };
        self.id_scopes.push((depth, around.id_seed, around.children));
        around.id_seed = fold(around.id_seed, hash(key));
        around.children = 0;
    }
    /// Ends the last id scope started by [`Ui::push_id`], restoring the parent box's sibling
    /// counter and advancing it by one.
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn pop_id(&mut self) {
        let depth = self.open.len();
        let Some((at, seed, children)) = self.id_scopes.pop() else {
            debug_assert!(false, "ui.pop_id() at {} has no matching ui.push_id()", std::panic::Location::caller());
            return;
        };
        debug_assert_eq!(at, depth, "ui.pop_id() at {} does not match the box that called ui.push_id()", std::panic::Location::caller());
        if let Some(around) = self.open.last_mut() {
            (around.id_seed, around.children) = (seed, children + 1);
        }
    }
    /// Runs `body` inside an id scope keyed by `key` ([`Ui::push_id`] … [`Ui::pop_id`]). Dynamic
    /// or conditional boxes inside `body` never shift the ids of widgets described after it.
    pub fn scope<R>(&mut self, key: impl Hash, body: impl FnOnce(&mut Self) -> R) -> R {
        self.push_id(key);
        let out = body(self);
        self.pop_id();
        out
    }
    #[inline(always)]
    fn id_for(&self, key: Option<u64>) -> Id {
        let Some(around) = self.open.last() else { return 0 };
        // A box without a key is identified by its index among its siblings.
        let id = stir(fold(around.id_seed, key.unwrap_or(around.children as u64 | 1 << 63)));
        if self.id_scopes.is_empty() {
            debug_assert_eq!(id, hash((self.tree.specs[around.at as usize].id, key.unwrap_or(around.children as u64 | 1 << 63))));
        }
        id
    }

    /// Fast path for `Ui::spacer`: a growing empty box with no id, input, focus or scroll.
    fn add_spacer(&mut self) {
        const GROW: u64 = 2 << 32 | 1.0f32.to_bits() as u64;
        const SUM: u64 = diff(Part::Width, 0, GROW) ^ diff(Part::Height, 0, GROW);
        self.add_plain_with::<false>(SUM, |parent, end, _| {
            let mut spec = Spec::default();
            (spec.frame.parent, spec.frame.size, spec.end) = (parent, [Length::Grow(1.0); 2], end);
            spec
        });
    }

    /// Fast path for `Ui::label`, `Ui::note` and `Ui::text`: a plain non-wrapping text box.
    pub(crate) fn add_text(&mut self, text: &str, font: Font, color: Color) {
        if self.open.is_empty() {
            return;
        }
        let [start, end] = self.keep(text);
        let content = Content::Text { start, end, font, color, wrap: false, side: Align::Start };
        self.add_plain_with::<false>(content.shape_key(), |parent, end, _| {
            let mut spec = Spec::default();
            (spec.frame.parent, spec.end, spec.content) = (parent, end, content);
            spec
        });
    }

    /// Fast path for `Ui::icon`: a plain fixed-size icon box.
    pub(crate) fn add_icon(&mut self, icon: Icon, size: f32, color: Color) {
        if self.shows.icon.is_none() {
            self.shows.icon = Some(crate::paint::draw_mask);
        }
        if self.open.is_empty() {
            return;
        }
        let px = 1u64 << 32 | size.to_bits() as u64;
        let sum = diff(Part::Width, 0, px) ^ diff(Part::Height, 0, px);
        let icon = self.keep_icon(icon);
        self.add_plain_with::<false>(sum, |parent, end, _| {
            let mut spec = Spec::default();
            (spec.frame.parent, spec.frame.size, spec.end, spec.content) = (parent, [Length::Px(size); 2], end, Content::Icon { icon, color });
            spec
        });
    }

    /// Fast path for `Ui::button` and `Ui::primary_button`: avoids copying `Theme`, avoids
    /// chained builder hashing, skips `press`/`interact` when neither hot, active nor focused,
    /// skips `tell` while no screen reader listens, and never pulls in icon/picture drawing.
    #[inline(never)]
    pub(crate) fn add_button(&mut self, label: &str, primary: bool) -> Response {
        const PAD_X: u64 = (11.0f32.to_bits() as u64) << 32;
        const BASE: u64 = diff(Part::PadBefore, 0, PAD_X) ^ diff(Part::PadAfter, 0, PAD_X) ^ diff(Part::Senses, 0, 1) ^ diff(Part::Focus, 0, 1);
        let Some(around) = self.open.last() else {
            return self.add_button_slow(label, primary);
        };
        if label.is_empty() || needs_fit(self.enabled, around) {
            return self.add_button_slow(label, primary);
        }
        let (parent, layer, seat, id_seed) = (around.at, around.layer, around.children, around.id_seed);
        let id = stir(fold(id_seed, seat as u64 | 1 << 63));
        let special = (id == self.hot) | (id == self.active) | (id == self.focus);
        let state = if special {
            self.press_button_special(id)
        } else {
            let (rect, contains_pointer) = match self.visible_boxes.rects.get(&id) {
                Some(&rect) => (rect, self.input.pointer.is_some_and(|at| rect.contains(at)) && self.hot_layer == self.layer_id()),
                None => (Rect::EMPTY, false),
            };
            Response { id, rect, contains_pointer, ..Default::default() }
        };
        let (fill, ink, edge, font, h, radius) = self.button_style(primary, state.pressed, state.hovered);
        if let Some(around) = self.open.last_mut() {
            around.children = seat + 1;
        }
        let [start, end] = self.keep(label);
        let content = Content::Text { start, end, font, color: ink, wrap: false, side: Align::Center };
        let h_bits = h.to_bits() as u64;
        let sum = BASE ^ diff(Part::Height, 0, 1 << 32 | h_bits) ^ diff(Part::Least, 0, h_bits << 32) ^ content.shape_key();
        let at = self.tree.specs.len() as u32;
        self.push_spec(sum, false, || {
            let frame = Frame { parent, size: [Length::Fit, Length::Px(h)], min: [h, 0.0], pad: Insets::xy(11.0, 0.0), senses: true, focus: true, ..Frame::default() };
            Spec { frame, end: at + 1, id, fill, border: edge, border_width: 1.0, radius, content, ..Spec::default() }
        });
        self.push_reachable(layer, id, at);
        (self.join_next, self.cells_next) = (false, false);
        if self.listening {
            self.tell(&state, Role::Button, None, "");
        }
        state
    }
    #[inline(always)]
    fn button_style(&self, primary: bool, pressed: bool, hovered: bool) -> (Color, Color, Color, Font, f32, f32) {
        let t = &self.theme;
        let (fill, ink, edge) = match (primary, pressed, hovered) {
            (true, true, _) => (t.accent.with_alpha(0.8), t.on_accent, Color::NONE),
            (true, false, true) => (t.accent.with_alpha(0.9), t.on_accent, Color::NONE),
            (true, false, false) => (t.accent, t.on_accent, Color::NONE),
            (false, true, _) => (t.selected, t.text, t.line_strong),
            (false, false, true) => (t.hover, t.text, t.line_strong),
            (false, false, false) => (t.raised, t.text, t.line),
        };
        (fill, ink, edge, if primary { t.font.bold() } else { t.font }, t.control_height, t.radius)
    }
    #[cold]
    #[inline(never)]
    fn add_button_slow(&mut self, label: &str, primary: bool) -> Response {
        let state = self.press_button_special(self.next_id());
        let (fill, ink, edge, font, h, radius) = self.button_style(primary, state.pressed, state.hovered);
        let empty = label.is_empty();
        let (fill, edge) = if empty && !primary && !state.pressed && !state.hovered { (Color::NONE, Color::NONE) } else { (fill, edge) };
        let el = self.el().h(Length::Px(h)).min(h, 0.0).fill(fill).border(edge, 1.0).radius(radius).sense().focusable();
        if empty {
            el.flow(Flow::Row).align(Align::Center, Align::Center).gap(6.0).open();
            self.close();
        } else {
            el.text(label, font, ink).text_align(Align::Center).pad(Insets::xy(11.0, 0.0)).show();
        }
        if self.listening {
            self.tell(&state, Role::Button, None, "");
        }
        state
    }
    #[cold]
    #[inline(never)]
    fn press_button_special(&mut self, id: Id) -> Response {
        let state = self.press(id);
        if state.hovered {
            self.set_cursor(Cursor::Hand);
        }
        state
    }

    /// Reserves out of line, builds `spec` straight into `specs`, and folds `sum` into `layout_key`.
    #[inline(always)]
    fn push_spec(&mut self, sum: u64, open: bool, build: impl FnOnce() -> Spec) {
        if self.tree.specs.len() == self.tree.specs.capacity() {
            grow(&mut self.tree.specs);
        }
        let spec = build();
        debug_assert_eq!(sum, spec.sum(), "the number kept for a box while it was described does not stand for the box");
        self.layout_key = fold(self.layout_key, sum ^ open as u64);
        self.tree.specs.push(spec);
    }
    /// Appends a focusable box to `reachable`, growing out of line.
    #[inline(always)]
    fn push_reachable(&mut self, layer: u32, id: Id, at: u32) {
        if self.reachable.len() == self.reachable.capacity() {
            grow(&mut self.reachable);
        }
        self.reachable.push((layer, id, at));
    }
    /// The response for a just-added box: reuses a prior `asked` answer if this box is it.
    #[inline(always)]
    fn response(&mut self, id: Id, senses: bool) -> Response {
        if !senses || id == 0 {
            return Response { id, ..Default::default() };
        }
        if self.asked.id == id { self.asked } else { self.interact(id) }
    }

    /// Fast path for a plain box (no key, input, focus, scroll, offset, wrap or edit):
    /// skips rare checks and writes directly into `specs`.
    #[inline]
    fn add_plain<const OPEN: bool>(&mut self, mut spec: Spec, sum: u64) -> Id {
        self.add_plain_with::<OPEN>(sum, |parent, end, id| {
            (spec.frame.parent, spec.end, spec.id) = (parent, end, id);
            spec
        })
    }
    /// Shared body of `add_plain`, `add_spacer`, `add_text`, and `add_icon`: builds the `Spec`
    /// after capacity is ensured so LLVM writes it straight into `specs` with no stack copy.
    #[inline(always)]
    fn add_plain_with<const OPEN: bool>(&mut self, sum: u64, mut build: impl FnMut(u32, u32, Id) -> Spec) -> Id {
        let Some(around) = self.open.last_mut() else { return 0 };
        if needs_fit(self.enabled, around) {
            let mut spec = build(0, 0, 0);
            return if OPEN { self.add_open(&mut spec, sum, None) } else { self.add_closed(&mut spec, sum, None) };
        }
        let (parent, layer, seat, id_seed, columns) = (around.at, around.layer, around.children, around.id_seed, around.columns);
        let at = self.tree.specs.len() as u32;
        around.children = seat + 1;
        let id = if OPEN { stir(fold(id_seed, seat as u64 | 1 << 63)) } else { 0 };
        self.push_spec(sum, OPEN, || build(parent, at + 1, id));
        if OPEN {
            self.push_open(at, id, layer, columns);
        } else {
            (self.join_next, self.cells_next) = (false, false);
        }
        id
    }

    /// Adds a built box and leaves it open for children.
    #[inline(never)]
    fn add_open(&mut self, spec: &mut Spec, sum: u64, key: Option<u64>) -> Id {
        self.add::<true>(spec, sum, key)
    }
    /// Adds a built box without leaving it open.
    #[inline(never)]
    fn add_closed(&mut self, spec: &mut Spec, sum: u64, key: Option<u64>) -> Id {
        self.add::<false>(spec, sum, key)
    }
    /// Adds a built box to the open box; `OPEN` leaves it open for children. `sum` is the hash
    /// of what layout reads of it. Returns the box's id (0 when nothing asks about it or no box
    /// is open).
    #[inline(always)]
    fn add<const OPEN: bool>(&mut self, spec: &mut Spec, mut sum: u64, key: Option<u64>) -> Id {
        let Some(around) = self.open.last_mut() else { return 0 };
        let at = self.tree.specs.len() as u32;
        let (parent, layer, seat, id_seed, columns, row, cells) = (around.at, around.layer, around.children, around.id_seed, around.columns, around.row, around.cells);
        let fit = needs_fit(self.enabled, around);
        around.children = seat + 1;
        (spec.frame.parent, spec.end) = (parent, at + 1);
        // Rare: the box is fitted to a large list or a table, or it is disabled.
        if fit {
            let cell = cells.then(|| columns[0].saturating_add(seat)).filter(|column| *column < columns[1]);
            sum = self.fit_in(spec, row, cell);
        }
        // Only a box that something will ask about needs an id: one with children, input,
        // focus, scrolling, or a key.
        let scrolls = spec.frame.scroll[0] | spec.frame.scroll[1];
        if OPEN || (key.is_some() | spec.frame.senses | spec.frame.focus | scrolls) {
            spec.id = stir(fold(id_seed, key.unwrap_or(seat as u64 | 1 << 63)));
        }
        if scrolls | (spec.offset[0] != 0.0) | (spec.offset[1] != 0.0) {
            sum ^= self.add_scroll_or_offset(spec, at, scrolls);
        }
        let (id, focus, edited, wraps) = (spec.id, spec.frame.focus, spec.select.is_some(), matches!(spec.content, Content::Text { wrap: true, .. }));
        if wraps | edited {
            if wraps {
                self.tree.wrapping.push(at);
            }
            if edited {
                self.typed_in = Some(at);
            }
        }
        // What layout reads of this box joins the run's hash compared with the last run's; and
        // with it, whether what follows goes inside.
        self.push_spec(sum, OPEN, || *spec);
        if spec.extra != 0 {
            self.commit_extra(at, spec.extra);
        }
        if focus {
            self.push_reachable(layer, id, at);
        }
        if OPEN {
            self.push_open(at, id, layer, columns);
        } else {
            (self.join_next, self.cells_next) = (false, false);
        }
        id
    }

    /// Commits pending cold per-box styles (`EXTRA_*`) into `Tree` for box `at`.
    #[cold]
    #[inline(never)]
    fn commit_extra(&mut self, at: u32, extra: u8) {
        if extra & EXTRA_RADII != 0 {
            self.tree.radii.push((at, self.pending_radii));
        }
        if extra & EXTRA_BORDERS != 0 {
            self.tree.border_sides.push((at, self.pending_border_sides.0, self.pending_border_sides.1));
        }
        if extra & EXTRA_SHADOW != 0 {
            self.tree.shadows.push((at, self.pending_shadow));
        }
        if extra & EXTRA_TRANSFORM != 0 {
            let tf = self.pending_transform;
            self.tree.transforms.push((at, tf));
            self.layout_key = fold(self.layout_key, hash((at, tf.scale.map(f32::to_bits), tf.rotate.to_bits())));
        }
    }

    /// Pushes box `at` onto the open stack, consuming any pending `join_next`/`cells_next` flags.
    #[inline(always)]
    fn push_open(&mut self, at: u32, id: Id, layer: u32, columns: [u32; 2]) {
        let (with_parent, cells) = (self.join_next, self.cells_next);
        if with_parent | cells {
            (self.join_next, self.cells_next) = (false, false);
        }
        #[cfg(debug_assertions)]
        let opened = std::panic::Location::caller();
        self.open.push(Open {
            at,
            children: 0,
            id_seed: fold(ID_INIT, id),
            with_parent,
            layer,
            columns,
            cells,
            row: 0.0,
            count: 0,
            #[cfg(debug_assertions)]
            opened,
        });
    }

    /// Applies scroll state and gutter reservation (or folds a non-zero offset) for a box,
    /// returning any change to its frame hash.
    #[cold]
    fn add_scroll_or_offset(&mut self, spec: &mut Spec, at: u32, scrolls: bool) -> u64 {
        if !scrolls {
            self.offsets_key = fold(self.offsets_key, (spec.offset[0].to_bits() as u64) << 32 | spec.offset[1].to_bits() as u64);
            return 0;
        }
        let id = spec.id;
        let offset = if self.scrolls.is_empty() { [0.0; 2] } else { self.scrolls.get(&id).copied().unwrap_or_default() };
        spec.offset = offset;
        self.scrollers.push(at);
        let mut frame = spec.frame;
        let mut change = crate::layout::grow_where_it_scrolls(&mut frame);
        // One that had a scroll bar keeps its gutter free: see `Ui::update_gutter`.
        if !self.gutters.is_empty() && self.gutters.get(&id).is_some_and(|gutter| gutter.reserved) {
            let was = frame.part(Part::Scroll);
            frame.reserve_gutter = true;
            change ^= diff(Part::Scroll, was, frame.part(Part::Scroll));
        }
        spec.frame = frame;
        self.offsets_key = fold(self.offsets_key, (offset[0].to_bits() as u64) << 32 | offset[1].to_bits() as u64);
        change
    }

    /// For a box that is not exactly as described: in a large list, a row as high as the rows;
    /// in a table row, a cell as wide as its column; disabled, paler and skipped by focus.
    /// Returns the new hash of what layout reads. (`spec` is never lent from here to a function
    /// pointer such as a table's: it could keep the reference, and `add` would then copy every
    /// box once more before pushing it, in case it changed. That copy was an eighth of the time
    /// of describing a window.)
    #[cold]
    fn fit_in(&mut self, spec: &mut Spec, row: f32, cell: Option<u32>) -> u64 {
        if row > 0.0 {
            spec.frame.size[1] = Length::Px(row);
        }
        // Screen readers get the row's index and count: only rows in view are described, and so
        // reported.
        if let Some(around) = self.open.last().filter(|_| row > 0.0 && self.listening) {
            let place = [around.children - 1, around.count];
            self.access_rows.push((self.tree.specs.len() as u32, place));
        }
        // Cells only exist in a table, which has set what it does with them. It gets a copy of
        // the box, for the reason above.
        if let (Some(column), Some(hooks)) = (cell, self.grids.hooks) {
            let mut seated = *spec;
            (hooks.seat)(self, &mut seated, column);
            *spec = seated;
        }
        if !self.enabled {
            (spec.frame.focus, spec.fill, spec.border) = (false, spec.fill.with_alpha(0.5), spec.border.with_alpha(0.5));
            match &mut spec.content {
                Content::Text { color, .. } | Content::Icon { color, .. } | Content::Drawing { color, .. } => *color = self.theme.text_faint,
                Content::Shape { shape } => self.shapes[*shape as usize].fade(self.theme.text_faint),
                Content::Stripes { color, .. } => *color = color.with_alpha(0.5),
                Content::Gradient { stops: [from, to], .. } => self.blends[*from as usize..*to as usize].iter_mut().for_each(|stop| stop.1 = stop.1.with_alpha(0.5)),
                _ => {}
            }
        }
        spec.sum()
    }
}

impl std::fmt::Debug for El<'_> {
    /// Its flow and size: what tells boxes apart while debugging.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("El").field("flow", &self.spec.frame.flow).field("size", &self.spec.frame.size).finish_non_exhaustive()
    }
}

impl El<'_> {
    /// Changes one part of what layout reads, keeping the hash in step: the old part is taken
    /// out, the new one put in.
    #[inline(always)]
    fn frame(mut self, part: Part, change: impl FnOnce(&mut Frame)) -> Self {
        let was = self.spec.frame.part(part);
        change(&mut self.spec.frame);
        self.sum ^= diff(part, was, self.spec.frame.part(part));
        self
    }
    /// Sets the content, replacing any.
    #[inline(always)]
    fn holds(mut self, content: Content) -> Self {
        self.sum ^= self.spec.content.shape_key() ^ content.shape_key();
        self.spec.content = content;
        self
    }
    /// Whether this box needs neither id lookup, input, focus, scroll, offset, edit, wrap nor extra style.
    #[inline(always)]
    fn is_plain(&self) -> bool {
        let f = &self.spec.frame;
        self.key.is_none()
            && self.spec.extra == 0
            && !(f.senses | f.focus | f.scroll[0] | f.scroll[1])
            && self.spec.offset == [0.0; 2]
            && self.spec.select.is_none()
            && !matches!(self.spec.content, Content::Text { wrap: true, .. })
    }

    /// Adds the box and leaves it open: what is described next goes into it, until
    /// [`close()`](Ui::close).
    ///
    /// With debug assertions, the call site is kept: a box never closed is reported with the
    /// app's line when the run ends (see [`Ui::run`]).
    #[inline]
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn open(mut self) -> Response {
        let plain = self.is_plain();
        let (ui, senses) = (self.ui, self.spec.frame.senses);
        let id = if plain { ui.add_plain::<true>(self.spec, self.sum) } else { ui.add_open(&mut self.spec, self.sum, self.key) };
        // The app's call site: `add` itself only knows its own caller.
        #[cfg(debug_assertions)]
        if let Some(open) = ui.open.last_mut() {
            open.opened = std::panic::Location::caller();
        }
        ui.response(id, senses)
    }
    /// Adds the box, runs `body` to describe its children, and closes it. Returns the box's
    /// [`Response`]. Prevents unclosed boxes across early returns or branches.
    #[inline]
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn with(mut self, body: impl FnOnce(&mut Ui)) -> Response {
        let plain = self.is_plain();
        let (ui, senses) = (self.ui, self.spec.frame.senses);
        let id = if plain { ui.add_plain::<true>(self.spec, self.sum) } else { ui.add_open(&mut self.spec, self.sum, self.key) };
        #[cfg(debug_assertions)]
        if let Some(open) = ui.open.last_mut() {
            open.opened = std::panic::Location::caller();
        }
        let response = ui.response(id, senses);
        body(ui);
        ui.close();
        response
    }
    /// Adds the box, empty.
    #[inline]
    pub fn show(mut self) -> Response {
        if self.is_plain() {
            self.ui.add_plain::<false>(self.spec, self.sum);
            return Response::default();
        }
        let senses = self.spec.frame.senses;
        let id = self.ui.add_closed(&mut self.spec, self.sum, self.key);
        self.ui.response(id, senses)
    }

    /// Identifies this box among its siblings in any order: for boxes that keep state (a scroll
    /// position) in lists that change.
    #[inline]
    pub fn key(mut self, key: impl Hash) -> Self {
        self.key = Some(hash(key));
        self
    }
    /// How it lays out its children: row, column, grid, stack.
    #[inline]
    pub fn flow(self, flow: Flow) -> Self {
        match flow {
            Flow::Grid(_) => self.ui.tree.grid = Some(&crate::layout::GRID_HOOKS),
            Flow::Wrap => self.ui.tree.wrap_flow = Some(&crate::layout::WRAP_HOOKS),
            _ => {}
        }
        self.frame(Part::Flow, |frame| frame.flow = flow)
    }
    /// Width: fit to content ([`Length::Fit`]), fixed units ([`Length::Px`]), or a share of the
    /// room left by the others ([`Length::Grow`]).
    #[inline]
    pub fn w(self, width: Length) -> Self {
        self.frame(Part::Width, |frame| frame.size[0] = width)
    }
    /// Height, the same way.
    #[inline]
    pub fn h(self, height: Length) -> Self {
        self.frame(Part::Height, |frame| frame.size[1] = height)
    }
    /// Fixed width and height.
    #[inline]
    pub fn size(self, width: f32, height: f32) -> Self {
        self.w(Length::Px(width)).h(Length::Px(height))
    }
    /// Takes all the room its parent has left, both ways.
    #[inline]
    pub fn grow(self) -> Self {
        self.w(Length::Grow(1.0)).h(Length::Grow(1.0))
    }
    /// Minimum width and height, in units.
    #[inline]
    pub fn min(self, width: f32, height: f32) -> Self {
        self.frame(Part::Least, |frame| frame.min = [width, height])
    }
    /// Maximum width and height, in units.
    #[inline]
    pub fn max(self, width: f32, height: f32) -> Self {
        self.frame(Part::Most, |frame| frame.max = [width, height])
    }
    /// Padding between its edge and its content.
    #[inline]
    #[doc(alias("padding"))]
    pub fn pad(self, pad: impl Into<Insets>) -> Self {
        let pad = pad.into();
        self.frame(Part::PadBefore, |frame| (frame.pad.left, frame.pad.top) = (pad.left, pad.top)).frame(Part::PadAfter, |frame| (frame.pad.right, frame.pad.bottom) = (pad.right, pad.bottom))
    }
    /// Gap between its children.
    #[inline]
    #[doc(alias("spacing"))]
    pub fn gap(self, gap: f32) -> Self {
        self.frame(Part::Gap, |frame| frame.gap = gap)
    }
    /// Gap between lines of a wrapping row, or rows of a grid, if not `gap` (as CSS `row-gap`):
    /// `.gap(6.0).line_gap(12.0)`. Ignored in other flows.
    pub fn line_gap(self, gap: f32) -> Self {
        // Kept beside the box, not in it (see `Tree::line_gaps`); the box goes at the end of
        // the list. Layout reads it, so it is in the layout hash.
        let at = self.ui.tree.specs.len() as u32;
        self.ui.tree.line_gaps.push((at, gap));
        self.ui.layout_key = fold(self.ui.layout_key, LINE_GAP ^ gap.to_bits() as u64);
        self
    }
    /// Where its children sit: along the flow, and across it. (In a scroll box, along it while
    /// they take less room than it has: a chat's few messages at its bottom, with
    /// [`Align::End`].)
    #[inline]
    pub fn align(self, along: Align, across: Align) -> Self {
        self.frame(Part::Align, |frame| (frame.along, frame.across) = (along, across))
    }
    /// Where this box sits, overriding its parent's alignment: across the parent's flow, and in
    /// a stack, both ways. One value sets both ([`Align::End`]: the far corner); a pair sets
    /// each, so a button strip at a row's end is `.place((Align::End, Align::Center))`: right,
    /// and vertically centred, whatever either's height.
    #[inline]
    pub fn place(self, place: impl Into<Placement>) -> Self {
        let place = place.into();
        self.frame(Part::Place, |frame| frame.place = Some(place))
    }
    /// Offsets it from where layout puts it, without moving what follows. In a stack, this puts
    /// it anywhere.
    #[inline]
    pub fn offset(self, x: f32, y: f32) -> Self {
        self.frame(Part::Nudge, |frame| frame.nudge = [x, y])
    }
    /// Fill colour.
    #[inline]
    pub fn fill(mut self, color: Color) -> Self {
        self.spec.fill = color;
        self
    }
    /// How bright it and what it holds show on an HDR screen, in times SDR white: 2.0 is twice
    /// as bright as white text. Capped at [`Ui::headroom`]. SDR screens show it as described,
    /// as do builds without the feature `hdr`.
    #[doc(alias("hdr", "nits", "edr"))]
    #[cfg_attr(not(feature = "hdr"), allow(unused_variables))]
    pub fn brightness(self, times: f32) -> Self {
        #[cfg(feature = "hdr")]
        if times.is_finite() && times > 0.0 && times != 1.0 {
            self.ui.light.bright.push((self.ui.tree.specs.len() as u32, times));
        }
        self
    }
    /// A vertical gradient fill, top to bottom. (Replaces other content: put children inside.)
    #[inline]
    pub fn gradient(self, top: Color, bottom: Color) -> Self {
        self.gradient_along(180.0, &[(0.0, top), (1.0, bottom)])
    }
    /// A horizontal gradient fill, left to right.
    #[inline]
    pub fn gradient_across(self, left: Color, right: Color) -> Self {
        self.gradient_along(90.0, &[(0.0, left), (1.0, right)])
    }
    /// A linear gradient of any number of stops, along a line through the centre at `degrees`
    /// from straight up: 90 is left to right, 180 top to bottom, 45 bottom left to top right.
    /// Each stop is a position from 0 to 1 and a colour, in order.
    pub fn gradient_along(self, degrees: f32, colors: &[(f32, Color)]) -> Self {
        self.fill_gradient(colors, Some(degrees))
    }
    /// Fills every other line of its content with `color`, from the second: zebra stripes for a
    /// grid's rows, or a column's boxes. A stripe spans the box inside its padding, and halfway
    /// into the gaps either side. Boxes kept in view ([`frozen`](Self::frozen)) are passed over;
    /// a long list's [`rows`](Ui::rows) in it take its stripes over, counted from the list's
    /// first row. (Replaces other content. In other flows it fills nothing.)
    pub fn stripes(self, color: Color) -> Self {
        self.ui.shows.stripes = Some(crate::paint::stripes);
        self.holds(Content::Stripes { color, first_row: None })
    }
    /// Stripes a long list's rows, the first of them row `first_row`: lines count from it, past
    /// the room for those above (see [`Ui::rows`]).
    pub(crate) fn row_stripes(self, color: Color, first_row: u32) -> Self {
        self.ui.shows.stripes = Some(crate::paint::stripes);
        self.holds(Content::Stripes { color, first_row: Some(first_row) })
    }
    /// A radial gradient from the centre: the first colour in the middle, the last at the edges
    /// (and in the corners beyond).
    pub fn gradient_around(self, colors: &[(f32, Color)]) -> Self {
        self.fill_gradient(colors, None)
    }
    /// Stores `colors` and sets a linear (`Some(degrees)`) or radial (`None`) gradient.
    fn fill_gradient(self, colors: &[(f32, Color)], turn: Option<f32>) -> Self {
        self.ui.shows.gradient = Some(|canvas, r, radius, colors, turn| canvas.gradient(r, radius, colors, turn));
        let from = self.ui.blends.len() as u32;
        self.ui.blends.extend_from_slice(colors);
        self.holds(Content::Gradient { stops: [from, from + colors.len() as u32], turn })
    }
    /// A border inside its edge: colour and width.
    #[inline]
    pub fn border(mut self, color: Color, width: f32) -> Self {
        (self.spec.border, self.spec.border_width) = (color, width);
        self
    }
    /// Individual border widths per side (`Insets { left, top, right, bottom }`, or `(l, t, r, b)`).
    /// Uniform widths take the fast path.
    pub fn border_sides(mut self, color: Color, sides: impl Into<Insets>) -> Self {
        let sides = sides.into();
        if sides.left == sides.top && sides.left == sides.right && sides.left == sides.bottom {
            return self.border(color, sides.left);
        }
        self.ui.shows.border_sides = Some(|canvas, r, corners, sides, color| canvas.border_sides(r, corners, sides, color));
        self.ui.pending_border_sides = (color, sides);
        self.spec.extra |= EXTRA_BORDERS;
        self
    }
    /// Corner radius, in units.
    #[inline]
    pub fn radius(mut self, radius: f32) -> Self {
        self.spec.radius = radius;
        self
    }
    /// Individual corner radii clockwise from top-left (`Corners`, `(tl, tr, br, bl)`, or `[tl, tr, br, bl]`).
    /// Uniform radii take the fast path.
    pub fn radii(mut self, corners: impl Into<Corners>) -> Self {
        let corners = corners.into();
        if corners.is_uniform() {
            return self.radius(corners.top_left);
        }
        self.ui.shows.rounded_corners = Some(|canvas, r, corners, color| canvas.rounded_corners(r, corners, color));
        self.ui.shows.border_sides = Some(|canvas, r, corners, sides, color| canvas.border_sides(r, corners, sides, color));
        self.ui.pending_radii = corners;
        self.spec.radius = corners.max_radius();
        self.spec.extra |= EXTRA_RADII;
        self
    }
    /// A soft shadow of this reach: for what floats over the rest.
    #[inline]
    pub fn shadow(self, reach: f32) -> Self {
        self.ui.shows.shadow = Some(|canvas, r, radius, reach, color| canvas.shadow(r, radius, reach, color));
        self.frame(Part::Shadow, |frame| frame.shadow = reach)
    }
    /// A custom outer or inset shadow: colour, offset, blur reach, spread, and `inset`.
    pub fn shadow_with(mut self, shadow: Shadow) -> Self {
        self.ui.shows.custom_shadow = Some(|canvas, r, corners, shadow| canvas.shadow_custom(r, corners, shadow));
        self.ui.pending_shadow = shadow;
        self.spec.extra |= EXTRA_SHADOW;
        let reach = shadow.outer_reach();
        self.frame(Part::Shadow, |frame| frame.shadow = reach)
    }
    /// Scales this box and its children uniformly around its centre (1.0 is identity).
    #[inline]
    pub fn scale(self, factor: f32) -> Self {
        self.scale_xy(factor, factor)
    }
    /// Scales this box and its children by `(x, y)` around its centre.
    pub fn scale_xy(self, x: f32, y: f32) -> Self {
        let (x, y) = (if x.is_finite() { x } else { 1.0 }, if y.is_finite() { y } else { 1.0 });
        if self.spec.extra & EXTRA_TRANSFORM == 0 {
            if x == 1.0 && y == 1.0 {
                return self;
            }
            self.ui.pending_transform = BoxTransform::default();
        }
        self.ui.pending_transform.scale = [x, y];
        self.mark_transformed()
    }
    /// Rotates this box and its children `degrees` clockwise around its centre.
    pub fn rotate(self, degrees: f32) -> Self {
        let degrees = if degrees.is_finite() { degrees } else { 0.0 };
        if self.spec.extra & EXTRA_TRANSFORM == 0 {
            if degrees == 0.0 {
                return self;
            }
            self.ui.pending_transform = BoxTransform::default();
        }
        self.ui.pending_transform.rotate = degrees;
        self.mark_transformed()
    }
    /// Enables the cold transform draw/visibility hooks when the pending transform is non-identity.
    fn mark_transformed(mut self) -> Self {
        if self.ui.pending_transform.is_identity() {
            self.spec.extra &= !EXTRA_TRANSFORM;
            return self;
        }
        self.ui.shows.transform = Some(crate::paint::draw_transform);
        self.ui.visible_boxes.transforms = Some(crate::visible_boxes::VisibleBoxes::transform);
        self.spec.extra |= EXTRA_TRANSFORM;
        self
    }
    /// Blurs what lies behind this box within its shape (including rounded corners) before
    /// drawing its fill, border and content: frosted glass (`radius` in units, 0 for none).
    pub fn backdrop_blur(mut self, radius: f32) -> Self {
        let blur = if radius.is_finite() { radius.clamp(0.0, 64.0).round() as u8 } else { 0 };
        self.spec.blur = blur;
        if blur > 0 {
            self.ui.shows.backdrop_blur = Some(crate::paint::backdrop_blur);
        }
        self
    }
    /// Draws it, with its content, as one layer at this opacity: 1 opaque, 0.5 half transparent
    /// (a part not ready yet, one fading with [`Ui::animate`]). At 0 it is hidden, as `hidden`
    /// does. Layout and input are unchanged. The layer is kept: while neither its content nor
    /// what is under it changes, a new opacity blends it again without drawing it.
    pub fn opacity(self, solid: f32) -> Self {
        let solid = if solid.is_nan() { 1.0 } else { solid.clamp(0.0, 1.0) };
        let fade = 255 - (solid * 255.0).round() as u8;
        if fade != 0 && fade != 255 {
            self.ui.shows.fade = Some(&crate::paint::FADES);
            self.ui.visible_boxes.fades = Some(crate::visible_boxes::VisibleBoxes::fade);
            self.ui.fading.get_or_insert_with(|| Box::new(crate::paint::Fading::default()));
        }
        self.fade(fade)
    }
    /// Hides it with its content if `hidden`, keeping its room: nothing is drawn, and pointer,
    /// focus and screen readers skip it. (An `if` removes its room too; this keeps the rest in
    /// place.)
    pub fn hidden(self, hidden: bool) -> Self {
        if hidden { self.fade(255) } else { self }
    }
    /// How much of it is faded out when drawn (see `Spec::fade`).
    fn fade(mut self, fade: u8) -> Self {
        self.sum ^= crate::layout::fade_key(self.spec.fade) ^ crate::layout::fade_key(fade);
        self.spec.fade = fade;
        if fade == 255 {
            self.ui.hiding = Some(Ui::keep_from_hidden);
        }
        self
    }
    /// Clips its content to its bounds.
    #[inline]
    pub fn clip(self) -> Self {
        self.frame(Part::Clip, |frame| frame.clip = true)
    }
    /// Shrinks when its row lacks room: down to its `min`, its content clipped (text ends in
    /// "…"). `readiness` is 1, 2 or 3: higher numbers give all they can before lower ones give
    /// any; equal ones share by how much each can give. (In a column, its height shrinks.)
    #[inline]
    pub fn shrink(self, readiness: u8) -> Self {
        self.frame(Part::Shrink, |frame| frame.shrink = readiness.clamp(1, 3)).clip()
    }
    /// Like `shrink`, but in rows only: in a column short of room it keeps its height
    /// (overflow runs out at the bottom). For a part whose text can wrap onto more lines and
    /// must never be squeezed away, such as a check box.
    #[inline]
    pub fn shrink_width(self, readiness: u8) -> Self {
        self.frame(Part::Shrink, |frame| frame.shrink = readiness.clamp(1, 3) | crate::layout::SHRINK_WIDTH).clip()
    }
    /// Content may be taller than the box, and scrolls with the wheel or scroll bar. With no
    /// height (no `h`, no `max` height) and not shrinking, it takes the height it is given, as
    /// `.h(Length::Grow(1.0))` does: at its content's height it would have nothing to scroll.
    #[inline]
    pub fn scroll(self) -> Self {
        self.frame(Part::Scroll, |frame| frame.scroll[1] = true).clip()
    }
    /// Content may be wider than the box, and scrolls sideways. With no width, it takes the
    /// width it is given, as `scroll` does the height.
    #[inline]
    pub fn scroll_x(self) -> Self {
        self.frame(Part::Scroll, |frame| frame.scroll[0] = true).clip()
    }
    /// Stays in view while its parent scrolls vertically: at the top if described before
    /// everything that scrolls in the parent, at the bottom if after (a table's header rows, a
    /// totals row, a list's heading). Content scrolls between; horizontally it scrolls along.
    /// Ignored in a box that does not scroll vertically. With [`sticky`](Self::sticky) too, it
    /// sticks to the top of the next box out that scrolls vertically while its parent passes
    /// through there.
    pub fn frozen(self) -> Self {
        let specs = &self.ui.tree.specs;
        let Some(around) = self.ui.open.last().map(|around| around.at).filter(|at| specs[*at as usize].frame.scroll[1]) else { return self };
        // At the top, while everything before it in that box is kept too. (Checked only here,
        // so unkept boxes cost nothing.)
        let before = std::iter::successors(Some(around + 1), |at| specs.get(*at as usize).map(|spec| spec.end)).take_while(|at| (*at as usize) < specs.len());
        let first = before.filter(|at| specs[*at as usize].frame.parent == around).all(|at| specs[at as usize].frame.pinned & FROZEN != 0);
        self.frame(Part::Pinned, |frame| frame.pinned = frame.pinned & !FROZEN | if first { FROZEN_TOP } else { FROZEN_BOTTOM })
    }
    /// Sticks to the top of the nearest box that scrolls vertically (the page does) while what
    /// follows it in its parent scrolls under it: a list's group heading, as CSS
    /// `position: sticky`. It scrolls away when its parent ends, or the next sticky box there
    /// arrives: so give each group its own box, or put headings in sequence with their rows
    /// between. What lies under it is hidden meanwhile. Without such a box around it, it stays
    /// where it is. Goes with [`sticky_x`](Self::sticky_x) and [`frozen`](Self::frozen).
    ///
    /// ```
    /// # use taut::Ui;
    /// # fn describe(ui: &mut Ui, groups: &[(&str, Vec<String>)]) {
    /// let t = ui.theme;
    /// ui.column().grow().scroll().open();
    /// for (name, rows) in groups {
    ///     ui.column().open();
    ///     ui.row().pad(6.0).fill(t.panel).sticky().open();
    ///     ui.label(name);
    ///     ui.close();
    ///     for row in rows {
    ///         ui.label(row);
    ///     }
    ///     ui.close();
    /// }
    /// ui.close();
    /// # }
    /// ```
    #[inline]
    pub fn sticky(self) -> Self {
        self.stick(STICKY_Y)
    }
    /// The same sideways: sticks to the left of the nearest box that scrolls horizontally (the
    /// page does) while what follows it in its parent scrolls under it, as a sticky column. A
    /// row's first cell, kept in view as the row scrolls left:
    ///
    /// ```
    /// # use taut::{Length, Ui};
    /// # fn describe(ui: &mut Ui, rows: &[[String; 8]]) {
    /// let t = ui.theme;
    /// ui.column().grow().scroll().scroll_x().open();
    /// for row in rows {
    ///     ui.row().open();
    ///     ui.el().w(Length::Px(120.0)).fill(t.panel).sticky_x().text(&row[0], t.font, t.text).show();
    ///     for cell in &row[1..] {
    ///         ui.el().w(Length::Px(120.0)).text(cell, t.font, t.text).show();
    ///     }
    ///     ui.close();
    /// }
    /// ui.close();
    /// # }
    /// ```
    #[inline]
    pub fn sticky_x(self) -> Self {
        self.stick(STICKY_X)
    }
    /// Makes it sticky along the axis of `bit`: `STICKY_X` or `STICKY_Y`.
    fn stick(self, bit: u8) -> Self {
        self.ui.tree.sticks = Some(&crate::layout::STICKING);
        self.frame(Part::Pinned, |frame| frame.pinned |= bit)
    }
    /// Draws its content this far left and up of where layout puts it: for a box following
    /// another's scrolling.
    #[inline]
    pub(crate) fn shifted(mut self, x: f32, y: f32) -> Self {
        self.spec.offset = [x, y];
        self
    }
    /// Takes pointer input: hover and clicks. (Reported in what `open` or `show` returns.)
    #[inline]
    pub fn sense(self) -> Self {
        self.frame(Part::Senses, |frame| frame.senses = true)
    }
    /// Takes focus: a Tab stop, and a click focuses it.
    #[inline]
    pub fn focusable(self) -> Self {
        self.frame(Part::Focus, |frame| frame.focus = true)
    }

    /// Holds text. A single line is vertically centred; wrapping text starts at the top.
    #[inline]
    pub fn text(self, text: &str, font: Font, color: Color) -> Self {
        let [start, end] = self.ui.keep(text);
        self.holds(Content::Text { start, end, font, color, wrap: false, side: Align::Start })
    }
    /// Horizontal text alignment when the box is wider than the text: start, centre or end. Per
    /// line, for wrapping text.
    #[inline]
    pub fn text_align(mut self, to: Align) -> Self {
        if let Content::Text { side, .. } = &mut self.spec.content {
            *side = to;
        }
        self
    }
    /// Wraps its text to the box's width.
    #[inline]
    pub fn wrap(self) -> Self {
        let Content::Text { start, end, font, color, side, .. } = self.spec.content else { return self };
        self.holds(Content::Text { start, end, font, color, wrap: true, side })
    }
    /// Its text is being edited: the selection (the second end is the cursor), in bytes, and
    /// whether the cursor shows now.
    pub(crate) fn select(mut self, range: Option<[u32; 2]>, cursor: bool) -> Self {
        (self.spec.select, self.spec.caret) = (range, cursor);
        self.frame(Part::Edited, |frame| frame.edited = range.is_some())
    }
    /// Holds an icon, `size` units square.
    #[inline]
    pub fn icon(self, icon: Icon, size: f32, color: Color) -> Self {
        self.ui.shows.icon = Some(crate::paint::draw_mask);
        self.drawn_icon(icon, size, color)
    }
    /// Holds an icon drawn the way the UI was given (`Shows::icon`): for the library's own
    /// title bar, which draws its few lines without parsing SVG paths.
    #[inline]
    pub(crate) fn drawn_icon(self, icon: Icon, size: f32, color: Color) -> Self {
        let icon = self.ui.keep_icon(icon);
        self.holds(Content::Icon { icon, color }).size(size, size)
    }
    /// Holds the app's own filled shape: a chart's area, a drawing. Filled with a colour or a
    /// gradient ([`Paint::Linear`], [`Paint::Radial`]). The shape is in units from the box's
    /// top left, clipped to the box.
    #[inline]
    pub fn shape<'a>(self, shape: &Path, ink: impl Into<Paint<'a>>) -> Self {
        let ink = ink.into();
        self.inked(shape, None, ink, pen::fully(None, &ink))
    }
    /// Holds the app's own shape, stroked: with a number, that width with round caps and joins;
    /// with a [`Pen`], its caps, joins and dashes. In a colour or a gradient.
    #[inline]
    pub fn outline<'a, 'b>(self, shape: &Path, pen: impl Into<Pen<'a>>, ink: impl Into<Paint<'b>>) -> Self {
        let (pen, ink) = (pen.into(), ink.into());
        self.inked(shape, Some(pen), ink, pen::fully(Some(&pen), &ink))
    }
    /// Holds a shape with its paint, and the code that draws it where the canvas cannot alone.
    fn inked(self, shape: &Path, pen: Option<Pen>, ink: Paint, full: Option<pen::Full>) -> Self {
        let ui = &mut *self.ui;
        ui.shows.shape = Some(Inked::draw);
        let at = ui.shapes_used;
        if at == ui.shapes.len() {
            ui.shapes.push(Inked::default());
        }
        ui.shapes[at].set(shape, pen, ink, full);
        ui.shapes_used += 1;
        self.holds(Content::Shape { shape: at as u32 })
    }
    /// Holds a 3D scene: triangle meshes ([`Ui::add_mesh`]), each placed as `shown` says, seen
    /// from `view`. It fills the box at any size, and redraws only when something changed.
    pub fn scene(self, view: &Camera, shown: &[MeshInstance]) -> Self {
        let run_gen = self.ui.run_gen;
        for mesh in shown {
            if let Some(stored) = mesh.texture.and_then(|pic| self.ui.pictures.get_mut(pic.0)) {
                stored.last_run = run_gen;
            }
        }
        let scene = self.ui.scenes.note(view, shown, &self.ui.pictures);
        self.holds(Content::Scene { scene })
    }
    /// Holds an image, at its pixel size unless a size is set after this.
    pub fn picture(self, picture: Picture) -> Self {
        self.ui.shows.picture = Some(|canvas, key, pixels, width, r, radius| canvas.rounded_picture_cached(key, pixels, width, r, radius));
        let run_gen = self.ui.run_gen;
        // A released image takes no room and shows nothing.
        let (wide, high) = match self.ui.pictures.get_mut(picture.0) {
            Some(stored) => {
                stored.last_run = run_gen;
                (stored.width as f32, (stored.pixels.len() / stored.width.max(1)) as f32)
            }
            None => (0.0, 0.0),
        };
        self.holds(Content::Picture { picture: picture.0, keep: false }).size(wide, high)
    }
    /// Holds an SVG drawing ([`Ui::add_drawing`]), at its own size unless a size is set after
    /// this, sharp at any size. `color` is `currentColor` (most icon sets' lines); unused by a
    /// drawing with its own colours.
    pub fn drawing(self, drawing: crate::svg::Drawing, color: Color) -> Self {
        // A released drawing takes no room and shows nothing.
        let ([wide, high], color) = self.ui.drawings.get(drawing.0).map_or(([0.0; 2], color), |kept| (kept.size(), kept.takes(color)));
        self.holds(Content::Drawing { drawing: drawing.0, color, keep: false }).size(wide, high)
    }
    /// Holds an animation ([`Ui::add_animation`]), at its pixel size unless a size is set after
    /// this. It shows the current frame and asks for a rerun when the next is due: only this
    /// box is redrawn then. (Paused while the window is minimized.)
    pub fn animation(self, animation: crate::animation::Animation) -> Self {
        let ui = &mut *self.ui;
        ui.shows.picture = Some(|canvas, key, pixels, width, r, radius| canvas.rounded_picture_cached(key, pixels, width, r, radius));
        // A released animation takes no room and shows nothing.
        let Some(anim) = ui.animations.get(animation.0) else { return self.holds(Content::Animation { animation: animation.0, frame: 0, keep: false }).size(0.0, 0.0) };
        let ([wide, high], (frame, wait)) = (anim.size(), anim.due(ui.now.saturating_sub(anim.since)));
        if let Some(wait) = wait.filter(|_| !ui.window_minimized()) {
            ui.wake_after(wait);
        }
        self.holds(Content::Animation { animation: animation.0, frame: frame as u32, keep: false }).size(wide as f32, high as f32)
    }
    /// Draws its image, animation or drawing as large as fits, aspect ratio kept, centred,
    /// instead of stretched. The box keeps its given size: `.grow()` after this makes a photo
    /// fill its room as large as it fits whole. (Ignored before the content, or on other
    /// content.)
    #[inline]
    pub fn keep_aspect(mut self) -> Self {
        if let Content::Picture { keep, .. } | Content::Drawing { keep, .. } | Content::Animation { keep, .. } = &mut self.spec.content {
            *keep = true;
        }
        self
    }
}
