//! Drag-to-reorder list with spring displacement and keyboard reordering (`Alt+Up` / `Alt+Down`).
//!
//! Call [`Ui::reorder_list`] on any slice `&mut [T]`: dragging an item lifts it in a floating
//! layer while neighbours smoothly spring out of the way, and dropping rotates the slice in place
//! and returns `Some((from, to))`. Unused, none of this is compiled in.
use crate::color::Color;
use crate::event::{Cursor, Key, Mods};
use crate::geom::pt;
use crate::id::Id;
use crate::layout::Length;
use crate::ui::{Anchor, Spring, Ui};

#[derive(Default)]
struct ReorderState {
    list: Id,
    dragging: Option<usize>,
    target: usize,
    grab_y: f32,
    pointer_y: f32,
    list_top: f32,
    list_left: f32,
    list_width: f32,
}

impl ReorderState {
    fn clear(&mut self) {
        self.dragging = None;
    }
}

/// Applies an in-place move of element `from` to index `to`.
fn apply_move<T>(items: &mut [T], from: usize, to: usize) -> Option<(usize, usize)> {
    if from == to || from >= items.len() || to >= items.len() {
        return None;
    }
    match from < to {
        true => items[from..=to].rotate_left(1),
        false => items[to..=from].rotate_right(1),
    }
    Some((from, to))
}

/// Target vertical displacement for non-dragged item `index` while `from` hovers over `target`.
fn slot_shift(index: usize, from: usize, target: usize, stride: f32) -> f32 {
    if from < target && index > from && index <= target {
        -stride
    } else if from > target && index >= target && index < from {
        stride
    } else {
        0.0
    }
}

impl Ui {
    /// Describes a vertically reorderable list over `items`.
    ///
    /// Each row is `item_height` units tall with `gap` between rows; `draw(ui, index, item, lifted)`
    /// builds one row's contents (`lifted` is true while that row is being dragged). Dragging
    /// lifts the row in a floating shadow layer while neighbours smoothly spring to make room;
    /// focused rows also reorder with `Alt+Up` and `Alt+Down`.
    ///
    /// Returns `Some((from, to))` on the run an item was moved (after updating `items` in place).
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn reorder_list<T>(&mut self, items: &mut [T], item_height: f32, gap: f32, mut draw: impl FnMut(&mut Self, usize, &mut T, bool)) -> Option<(usize, usize)> {
        let list_id = self.next_id();
        let stride = (item_height.max(1.0) + gap.max(0.0)).max(1.0);
        let drag_moved = self.step_reorder(list_id, items, stride);
        let (dragging, target, list_left, list_width, lifted_y) = self.read_reorder(list_id);

        self.column().w(Length::Grow(1.0)).gap(gap.max(0.0)).open();
        let (count, mut start_drag, mut kb_moved) = (items.len(), None, None);
        for (i, item) in items.iter_mut().enumerate() {
            if dragging == Some(i) {
                let t = self.theme;
                self.el().key(i).w(Length::Grow(1.0)).h(Length::Px(item_height)).radius(6.0).fill(t.accent.with_alpha(0.08)).border(t.accent.with_alpha(0.35), 1.0).show();
                continue;
            }
            let shift_target = dragging.map_or(0.0, |from| slot_shift(i, from, target, stride));
            let spring_id = list_id ^ ((i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x5245_4f52);
            let dy = if dragging.is_some() { self.spring(spring_id, shift_target, Spring::SNAPPY) } else { 0.0 };
            let resp = self.el().key(i).w(Length::Grow(1.0)).h(Length::Px(item_height)).offset(0.0, dy).sense().focusable().open();
            self.scope(i, |ui| draw(ui, i, item, false));
            self.close();
            if resp.hovered && dragging.is_none() {
                self.set_cursor(Cursor::Move);
            }
            if dragging.is_none() && resp.pressed && self.input.pressed[0] {
                start_drag = Some((i, resp.rect));
            }
            if drag_moved.is_none() && kb_moved.is_none() && dragging.is_none() && resp.focused {
                kb_moved = self.keyboard_reorder(i, count);
            }
        }
        self.close();

        let moved = drag_moved.or_else(|| {
            kb_moved.and_then(|(from, to)| {
                self.again = true;
                apply_move(items, from, to)
            })
        });
        if let Some((index, rect)) = start_drag {
            self.begin_reorder(list_id, index, rect, stride);
        }
        if let Some(from) = dragging
            && from < items.len()
        {
            self.layer(list_id ^ 0x4c49_4654, Anchor::At(pt(list_left, lifted_y)), false, Color::NONE);
            self.el().w(Length::Px(list_width.max(40.0))).h(Length::Px(item_height)).scale(1.02).shadow(14.0).open();
            self.scope(from, |ui| draw(ui, from, &mut items[from], true));
            self.close();
        }
        moved
    }

    /// Updates active drag target or commits a drop when the primary mouse button is released.
    fn step_reorder<T>(&mut self, list_id: Id, items: &mut [T], stride: f32) -> Option<(usize, usize)> {
        let pointer_y = self.pointer().map(|p| p.y);
        let down = self.input.down[0];
        let state = self.reorder_state.as_deref_mut()?.downcast_mut::<ReorderState>()?;
        if state.list != list_id {
            return None;
        }
        let from = state.dragging?;
        if from >= items.len() {
            state.clear();
            return None;
        }
        if down {
            if let Some(py) = pointer_y {
                state.pointer_y = py;
            }
            let top_y = state.pointer_y - state.grab_y;
            let raw = ((top_y - state.list_top) / stride).round() as isize;
            state.target = raw.clamp(0, items.len().saturating_sub(1) as isize) as usize;
            self.set_cursor(Cursor::Move);
            self.follow_pointer();
            return None;
        }
        let target = state.target;
        state.clear();
        let moved = apply_move(items, from, target);
        self.again = true;
        moved
    }

    fn read_reorder(&self, list_id: Id) -> (Option<usize>, usize, f32, f32, f32) {
        let Some(state) = self.reorder_state.as_deref().and_then(|any| any.downcast_ref::<ReorderState>()) else {
            return (None, 0, 0.0, 0.0, 0.0);
        };
        if state.list != list_id {
            return (None, 0, 0.0, 0.0, 0.0);
        }
        (state.dragging, state.target, state.list_left, state.list_width, state.pointer_y - state.grab_y)
    }

    fn begin_reorder(&mut self, list_id: Id, index: usize, r: crate::geom::Rect, stride: f32) {
        let py = self.pointer().map_or(r.y + r.h * 0.5, |p| p.y);
        let any = self.reorder_state.get_or_insert_with(|| Box::new(ReorderState::default()));
        let Some(state) = any.downcast_mut::<ReorderState>() else { return };
        state.list = list_id;
        state.dragging = Some(index);
        state.target = index;
        state.grab_y = py - r.y;
        state.pointer_y = py;
        state.list_top = r.y - index as f32 * stride;
        state.list_left = r.x;
        state.list_width = r.w;
        self.again = true;
    }

    fn keyboard_reorder(&mut self, index: usize, len: usize) -> Option<(usize, usize)> {
        let alt = Mods { alt: true, ..Mods::NONE };
        if index > 0 && self.key(Key::Up, alt) {
            return Some((index, index - 1));
        }
        if index + 1 < len && self.key(Key::Down, alt) {
            return Some((index, index + 1));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use crate::geom::pt;
    use crate::testing::Trial;

    #[test]
    fn reorder_list_moves_items_by_drag_and_keyboard() {
        struct App {
            items: Vec<&'static str>,
            moved: Option<(usize, usize)>,
        }
        let mut trial = Trial::new(App { items: vec!["Alpha", "Beta", "Gamma", "Delta"], moved: None }, |app, ui| {
            ui.column().grow().pad(12.0).with(|ui| {
                if let Some(change) = ui.reorder_list(&mut app.items, 36.0, 6.0, |ui, _, label, lifted| {
                    let fill = if lifted { ui.theme.accent } else { ui.theme.panel };
                    ui.row().grow().pad(8.0).radius(6.0).fill(fill).with(|ui| {
                        ui.label(label);
                    });
                }) {
                    app.moved = Some(change);
                }
            });
        });
        trial.resize(320.0, 260.0, 1.0);
        // Drag "Alpha" (row 0, y ~ 30) down to row 2 (y ~ 114).
        trial.drag(pt(80.0, 30.0), pt(80.0, 114.0));
        assert_eq!(trial.app.moved, Some((0, 2)));
        assert_eq!(trial.app.items, vec!["Beta", "Gamma", "Alpha", "Delta"]);

        // Keyboard Alt+Up on focused item 1 ("Gamma") moves it to 0.
        trial.app.moved = None;
        trial.key("Tab");
        trial.key("Tab");
        trial.key("Alt+Up");
        assert_eq!(trial.app.moved, Some((1, 0)));
        assert_eq!(trial.app.items, vec!["Gamma", "Beta", "Alpha", "Delta"]);
    }
}
