//! Built-in live DevTools / box inspector overlay.
//!
//! Call [`Ui::devtools_toggle`] (toggles on `F12`) or [`Ui::devtools`] at the end of your
//! description function. Hovering any box highlights its layout rectangle and displays its id,
//! flow, geometry, padding, gap, corner radius, extra styles, and frame dirty-redraw stats.
//! Unused, none of this is compiled in.
use crate::color::Color;
use crate::event::{Key, Mods};
use crate::geom::{Rect, pt};
use crate::id::Id;
use crate::layout::{Align, EXTRA_BORDERS, EXTRA_RADII, EXTRA_SHADOW, EXTRA_TRANSFORM, Flow, Length};
use crate::ui::{Anchor, Ui};

const DEVTOOLS_HUD_ID: Id = 0xDE70_0150_7A07_0001;
const DEVTOOLS_BOX_ID: Id = 0xDE70_0150_7A07_0002;
const DEVTOOLS_DIRTY_ID: Id = 0xDE70_0150_7A07_0003;

#[derive(Default)]
struct DevToolsState {
    /// First box index belonging to the DevTools overlay on the previous frame (excluded from
    /// picking so the overlay never inspects itself).
    prev_start: u32,
    show_dirty: bool,
    last_dirty: Vec<Rect>,
}

struct Picked {
    at: u32,
    rect: Rect,
}

fn flow_name(flow: Flow) -> &'static str {
    match flow {
        Flow::Row => "Row",
        Flow::Column => "Column",
        Flow::Stack => "Stack",
        Flow::Grid(_) => "Grid",
        Flow::Wrap => "Wrap",
    }
}

impl Ui {
    /// Toggles the built-in live DevTools inspector with `F12` and draws it while `*open` is true.
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn devtools_toggle(&mut self, open: &mut bool) {
        if self.key(Key::F(12), Mods::NONE) {
            *open = !*open;
            self.again = true;
        }
        self.devtools(open);
    }

    /// Draws the built-in live DevTools inspector overlay while `*open` is true. Call near the
    /// end of your description function so it inspects the full window.
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn devtools(&mut self, open: &mut bool) {
        if !*open {
            return;
        }
        let app_boxes = self.tree.specs.len() as u32;
        let interacted = self.input.moved || self.input.pressed.iter().any(|&p| p) || self.input.released.iter().any(|&r| r) || !self.input.strokes.is_empty();
        let dirty_now: Vec<Rect> = if interacted { self.places.iter().copied().filter(|r| !r.is_empty()).collect() } else { Vec::new() };
        let (prev_start, show_dirty, dirty_rects) = {
            let any = self.devtools_state.get_or_insert_with(|| Box::new(DevToolsState::default()));
            let state = any.downcast_mut::<DevToolsState>().unwrap();
            if !dirty_now.is_empty() {
                state.last_dirty = dirty_now;
            }
            let prev = if state.prev_start == 0 { app_boxes } else { state.prev_start };
            state.prev_start = app_boxes;
            (prev, state.show_dirty, state.last_dirty.clone())
        };
        let visible_count = self.visible_boxes.boxes.iter().filter(|b| !b.leaving && b.at < prev_start).count();
        let picked = self.devtools_pick(prev_start);
        if let Some(hit) = &picked {
            self.devtools_highlight(hit.rect);
        }
        if show_dirty {
            self.devtools_draw_dirty(&dirty_rects);
        }
        let (close_clicked, toggle_dirty) = self.devtools_hud(picked.as_ref(), app_boxes, visible_count, show_dirty);
        if close_clicked {
            *open = false;
            self.again = true;
        }
        if toggle_dirty && let Some(state) = self.devtools_state.as_deref_mut().and_then(|any| any.downcast_mut::<DevToolsState>()) {
            state.show_dirty = !state.show_dirty;
            self.again = true;
        }
    }

    /// Finds the deepest visible non-DevTools box currently containing the pointer.
    fn devtools_pick(&self, limit: u32) -> Option<Picked> {
        let p = self.pointer()?;
        let mut best = None;
        for seen in &self.visible_boxes.boxes {
            if seen.leaving || seen.at >= limit || !seen.rect.contains(p) {
                continue;
            }
            best = Some(Picked { at: seen.at, rect: seen.rect });
        }
        best
    }

    /// Draws the non-blocking highlight outline around the hovered box.
    fn devtools_highlight(&mut self, r: Rect) {
        if r.is_empty() {
            return;
        }
        let accent = Color::rgb(0x38bdf8);
        self.layer(DEVTOOLS_BOX_ID, Anchor::At(pt(r.x, r.y)), false, Color::NONE);
        self.el().size(r.w, r.h).fill(accent.with_alpha(0.12)).border(accent, 1.5).open();
        self.close();
    }

    /// Draws translucent outlines over the last frame's dirty redraw regions.
    fn devtools_draw_dirty(&mut self, rects: &[Rect]) {
        let mark = Color::rgb(0xf43f5e);
        self.layer(DEVTOOLS_DIRTY_ID, Anchor::At(pt(0.0, 0.0)), false, Color::NONE);
        let win = self.size();
        self.el().size(win.w, win.h).open();
        for r in rects {
            self.el().place(Align::Start).offset(r.x, r.y).size(r.w, r.h).fill(mark.with_alpha(0.10)).border(mark.with_alpha(0.85), 1.0).show();
        }
        self.close();
    }

    /// Draws the floating frosted-glass inspector HUD in a corner away from the pointer.
    fn devtools_hud(&mut self, picked: Option<&Picked>, app_boxes: u32, visible_count: usize, show_dirty: bool) -> (bool, bool) {
        let win = self.size();
        let corner = match self.pointer() {
            Some(p) if p.x > win.w * 0.55 && p.y > win.h * 0.55 => Anchor::Corner(Align::Start, Align::End),
            _ => Anchor::Corner(Align::End, Align::End),
        };
        let bg = Color::rgba(14, 18, 28, 224);
        let border = Color::rgba(56, 189, 248, 95);
        let title_font = crate::text::Font { size: 12.0, ..self.theme.font }.bold();
        let body_font = crate::text::Font { size: 11.0, ..self.theme.font };
        let dim = Color::rgb(0x94a3b8);
        let bright = Color::rgb(0xf1f5f9);
        let accent = Color::rgb(0x38bdf8);
        self.layer(DEVTOOLS_HUD_ID, corner, false, Color::NONE);
        self.column().w(Length::Px(286.0)).pad(12.0).gap(6.0).radius(12.0).backdrop_blur(12.0).fill(bg).border(border, 1.0).shadow(16.0).open();

        self.row().w(Length::Grow(1.0)).align(Align::Spread, Align::Center).open();
        self.el().text("taut DevTools  (F12)", title_font, accent).show();
        self.row().gap(6.0).align(Align::End, Align::Center).open();
        let d_fill = if show_dirty { Color::rgba(244, 63, 94, 70) } else { Color::rgba(255, 255, 255, 16) };
        let toggle_dirty = self.el().pad((6.0, 2.0)).radius(5.0).fill(d_fill).text("Dirty", body_font, bright).sense().show().clicked;
        let close_clicked = self.el().pad((6.0, 2.0)).radius(5.0).fill(Color::rgba(255, 255, 255, 16)).text("x", body_font, bright).sense().show().clicked;
        self.close();
        self.close();

        self.el().w(Length::Grow(1.0)).h(Length::Px(1.0)).fill(Color::rgba(255, 255, 255, 24)).show();

        let stats = format!("Tree: {app_boxes} boxes   Visible: {visible_count}   Scale: {:.2}x", self.scale);
        self.el().text(&stats, body_font, dim).show();
        let ids = format!("Hot: #{:08x}   Focus: #{:08x}", self.hot & 0xffff_ffff, self.focus & 0xffff_ffff);
        self.el().text(&ids, body_font, dim).show();

        self.el().w(Length::Grow(1.0)).h(Length::Px(1.0)).fill(Color::rgba(255, 255, 255, 24)).show();

        if let Some(hit) = picked {
            self.devtools_box_details(hit, body_font, bright, dim);
        } else {
            self.el().text("Hover any element to inspect its layout.", body_font, dim).show();
        }
        self.close();
        (close_clicked, toggle_dirty)
    }

    fn devtools_box_details(&mut self, hit: &Picked, font: crate::text::Font, bright: Color, dim: Color) {
        let r = hit.rect;
        let Some(spec) = self.tree.specs.get(hit.at as usize).copied() else {
            self.el().text(&format!("Rect: {:.0}, {:.0}  ({:.0} x {:.0})", r.x, r.y, r.w, r.h), font, bright).show();
            return;
        };
        let children = spec.end.saturating_sub(hit.at + 1);
        let head = format!("Box #{}  {}  (desc: {children})  id:{:08x}", hit.at, flow_name(spec.frame.flow), spec.id & 0xffff_ffff);
        self.el().text(&head, font, bright).show();
        let geom = format!("Rect: {:.1}, {:.1}   Size: {:.1} x {:.1}", r.x, r.y, r.w, r.h);
        self.el().text(&geom, font, dim).show();
        let p = spec.frame.pad;
        let box_style = format!("Pad: {:.0},{:.0},{:.0},{:.0}   Gap: {:.0}   R: {:.0}", p.left, p.top, p.right, p.bottom, spec.frame.gap, spec.radius);
        self.el().text(&box_style, font, dim).show();
        let mut tags = Vec::new();
        if spec.fade > 0 {
            tags.push(format!("opacity {:.0}%", (255 - spec.fade) as f32 / 2.55));
        }
        if spec.blur > 0 {
            tags.push(format!("blur {}u", spec.blur));
        }
        if spec.extra & EXTRA_RADII != 0 {
            tags.push("radii".into());
        }
        if spec.extra & EXTRA_BORDERS != 0 {
            tags.push("border_sides".into());
        }
        if spec.extra & EXTRA_SHADOW != 0 {
            tags.push("shadow_with".into());
        }
        if spec.extra & EXTRA_TRANSFORM != 0
            && let Some(tf) = self.tree.transform_of(hit.at)
        {
            tags.push(format!("tf {:.2}x {:.0}deg", tf.scale[0], tf.rotate));
        }
        if !tags.is_empty() {
            self.el().text(&format!("Effects: {}", tags.join(" · ")), font, bright).show();
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::geom::pt;
    use crate::testing::Trial;

    #[test]
    fn devtools_toggles_with_f12_and_inspects_hovered_box_cleanly() {
        let mut trial = Trial::new(false, |open, ui| {
            let t = ui.theme;
            ui.column().grow().pad(16.0).gap(8.0).with(|ui| {
                ui.el().size(140.0, 44.0).radius(8.0).fill(t.accent).text("Target", t.font, t.on_accent).sense().show();
            });
            ui.devtools_toggle(open);
        });
        assert!(!trial.app);
        trial.key("F12");
        assert!(trial.app);
        trial.move_to(pt(60.0, 36.0));
        assert!(trial.app);
        trial.key("F12");
        assert!(!trial.app);
    }
}
