//! Creative, audio, and game-tool controls: rotary knob, 2D XY pad, interactive curve/envelope
//! editor, and multi-track keyframe timeline scrubber. Unused, none of this is compiled in.
use crate::accessibility::Role;
use crate::color::Color;
use crate::event::{Cursor, Key, Mods};
use crate::geom::Rect;
use crate::id::Id;
use crate::layout::{Align, Flow, Length};
use crate::path::Path;
use crate::pen::{Cap, Join, Pen};
use crate::ui::{Response, Ui};
use std::f32::consts::PI;
use std::ops::RangeInclusive;

/// One track in [`Ui::timeline`]: label, keyframe accent colour, and sorted keyframe times.
#[derive(Clone, Debug, PartialEq)]
pub struct TimelineTrack {
    /// Track name shown in the left header column.
    pub name: String,
    /// Colour of this track's diamond keyframes.
    pub color: Color,
    /// Keyframe timestamps in `0.0..=duration`.
    pub keys: Vec<f32>,
}

impl TimelineTrack {
    /// Creates a track with `name`, `color`, and initial keyframe `keys`.
    pub fn new(name: impl Into<String>, color: Color, keys: Vec<f32>) -> Self {
        TimelineTrack { name: name.into(), color, keys }
    }
}

#[derive(Default)]
struct CreativeState {
    /// Active drag target for curve_editor: `(widget_id, point_index)`.
    curve_drag: Option<(Id, usize)>,
    /// Active drag target for timeline: `(widget_id, track_index, key_index)`.
    key_drag: Option<(Id, usize, usize)>,
}

/// Appends a circular arc from `start_rad` to `end_rad` (standard screen coords, y down).
fn add_arc(path: &mut Path, cx: f32, cy: f32, r: f32, start_rad: f32, end_rad: f32) {
    let span = end_rad - start_rad;
    if span.abs() < 1e-4 {
        return;
    }
    let steps = ((span.abs() / (PI * 0.25)).ceil() as usize).clamp(1, 16);
    let step = span / steps as f32;
    let k = (4.0 / 3.0) * (step * 0.25).tan();
    let (s0, c0) = start_rad.sin_cos();
    path.move_to(cx + r * c0, cy + r * s0);
    for i in 0..steps {
        let (a0, a1) = (start_rad + i as f32 * step, start_rad + (i + 1) as f32 * step);
        let ((s0, c0), (s1, c1)) = (a0.sin_cos(), a1.sin_cos());
        let (x0, y0, x1, y1) = (cx + r * c0, cy + r * s0, cx + r * c1, cy + r * s1);
        path.cubic_to(x0 - k * r * s0, y0 + k * r * c0, x1 + k * r * s1, y1 - k * r * c1, x1, y1);
    }
}

/// Evaluates Catmull-Rom cubic Bezier segments through sorted control points.
fn build_curve_path(points: &[[f32; 2]], w: f32, h: f32, pad: f32, close_fill: bool) -> Path {
    let mut path = Path::new();
    let n = points.len();
    if n < 2 {
        return path;
    }
    let (iw, ih) = ((w - pad * 2.0).max(1.0), (h - pad * 2.0).max(1.0));
    let to_px = |p: [f32; 2]| [pad + p[0].clamp(0.0, 1.0) * iw, pad + (1.0 - p[1].clamp(0.0, 1.0)) * ih];
    let first = to_px(points[0]);
    path.move_to(first[0], first[1]);
    for i in 0..n - 1 {
        let p0 = to_px(points[i.saturating_sub(1)]);
        let p1 = to_px(points[i]);
        let p2 = to_px(points[i + 1]);
        let p3 = to_px(points[(i + 2).min(n - 1)]);
        let c1 = [p1[0] + (p2[0] - p0[0]) / 6.0, (p1[1] + (p2[1] - p0[1]) / 6.0).clamp(pad, pad + ih)];
        let c2 = [p2[0] - (p3[0] - p1[0]) / 6.0, (p2[1] - (p3[1] - p1[1]) / 6.0).clamp(pad, pad + ih)];
        path.cubic_to(c1[0], c1[1], c2[0], c2[1], p2[0], p2[1]);
    }
    if close_fill {
        let last = to_px(points[n - 1]);
        path.line_to(last[0], pad + ih);
        path.line_to(first[0], pad + ih);
        path.close();
    }
    path
}

fn round_pen(width: f32) -> Pen<'static> {
    Pen { width, cap: Cap::Round, join: Join::Round, ..Pen::new(width) }
}

impl Ui {
    /// A rotary knob for `value` within `range`: drag vertically (`Shift` for 10× fine-tune),
    /// scroll the wheel, use arrow keys, or double-click to reset to `default`.
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn knob(&mut self, value: &mut f32, range: RangeInclusive<f32>, default: f32) -> Response {
        let (lo, hi) = (*range.start(), *range.end());
        let span = (hi - lo).max(f32::MIN_POSITIVE);
        let size = 48.0f32;
        let t = self.theme;
        let was = *value;

        let resp = self.el().flow(Flow::Stack).size(size, size).radius(size * 0.5).sense().focusable().open();
        let norm = ((*value - lo) / span).clamp(0.0, 1.0);
        let (a_start, a_sweep) = (135.0f32.to_radians(), 270.0f32.to_radians());
        let a_val = a_start + norm * a_sweep;
        let (cx, cy, r) = (size * 0.5, size * 0.5, size * 0.37);

        let mut track = Path::new();
        add_arc(&mut track, cx, cy, r, a_start, a_start + a_sweep);
        let mut active = Path::new();
        add_arc(&mut active, cx, cy, r, a_start, a_val);
        let (sn, cs) = a_val.sin_cos();
        let mut needle = Path::new();
        needle.move_to(cx + cs * (r * 0.25), cy + sn * (r * 0.25));
        needle.line_to(cx + cs * (r - 2.0), cy + sn * (r - 2.0));

        let face = if resp.pressed || resp.hovered { t.raised } else { t.panel };
        let cap_r = r - 4.5;
        self.el().place(Align::Center).size(cap_r * 2.0, cap_r * 2.0).radius(cap_r).fill(face).border(t.line_strong, 1.0).show();
        self.el().size(size, size).outline(&track, round_pen(3.2), t.line_strong).show();
        if norm > 0.002 {
            self.el().size(size, size).outline(&active, round_pen(3.4), t.accent).show();
        }
        self.el().size(size, size).outline(&needle, round_pen(2.0), t.text).show();
        self.close();

        self.knob_input(&resp, value, lo, hi, span, default);
        let changed = (*value - was).abs() > f32::EPSILON;
        if changed {
            self.again = true;
        }
        self.tell_value_named(&resp, Role::Slider, [*value, lo, hi], "");
        Response { changed, ..resp }
    }

    fn knob_input(&mut self, resp: &Response, value: &mut f32, lo: f32, hi: f32, span: f32, default: f32) {
        if resp.hovered || resp.pressed {
            self.set_cursor(Cursor::ResizeY);
        }
        if resp.pressed {
            self.follow_pointer();
        }
        if resp.double_clicked {
            *value = default.clamp(lo, hi);
            return;
        }
        let fine = if self.input.mods.shift { 0.1 } else { 1.0 };
        if let Some((delta, start)) = self.drag_delta(resp, [*value, 0.0, 0.0, 0.0]) {
            *value = (start[0] - delta.y / 140.0 * span * fine).clamp(lo, hi);
        }
        if let Some([_, dy]) = self.wheel_delta(resp) {
            *value = (*value - dy.signum() * span * 0.02 * fine).clamp(lo, hi);
        }
        if resp.focused {
            let step = span * 0.02 * fine;
            if self.key(Key::Up, Mods::NONE) || self.key(Key::Right, Mods::NONE) {
                *value = (*value + step).clamp(lo, hi);
            } else if self.key(Key::Down, Mods::NONE) || self.key(Key::Left, Mods::NONE) {
                *value = (*value - step).clamp(lo, hi);
            } else if self.key(Key::Home, Mods::NONE) {
                *value = lo;
            } else if self.key(Key::End, Mods::NONE) {
                *value = hi;
            }
        }
    }

    /// A 2D XY control pad over `value` in `[0.0..=1.0, 0.0..=1.0]` (`y = 0` at bottom, `1` at top).
    /// Click or drag to position (`Shift` for fine-tune), double-click to centre, or nudge with
    /// arrow keys.
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn xy_pad(&mut self, value: &mut [f32; 2], size: f32) -> Response {
        let size = size.max(48.0);
        let t = self.theme;
        let was = *value;
        let pad = 8.0f32;
        let inner = (size - pad * 2.0).max(1.0);

        let resp = self.el().flow(Flow::Stack).size(size, size).radius(8.0).fill(t.panel).border(t.line_strong, 1.0).clip().sense().focusable().open();
        let (px, py) = (pad + value[0].clamp(0.0, 1.0) * inner, pad + (1.0 - value[1].clamp(0.0, 1.0)) * inner);

        // Subtle grid + crosshair lines.
        let mut grid = Path::new();
        for k in 1..4 {
            let at = pad + inner * (k as f32 / 4.0);
            grid.move_to(at, pad);
            grid.line_to(at, pad + inner);
            grid.move_to(pad, at);
            grid.line_to(pad + inner, at);
        }
        self.el().size(size, size).outline(&grid, 1.0, t.line).show();

        let mut cross = Path::new();
        cross.move_to(px, 0.0);
        cross.line_to(px, size);
        cross.move_to(0.0, py);
        cross.line_to(size, py);
        self.el().size(size, size).outline(&cross, 1.0, t.accent.with_alpha(0.45)).show();

        // Glowing puck at current XY coordinate.
        self.el().place(Align::Start).offset(px - 10.0, py - 10.0).size(20.0, 20.0).radius(10.0).fill(t.accent.with_alpha(0.22)).show();
        self.el().place(Align::Start).offset(px - 5.5, py - 5.5).size(11.0, 11.0).radius(5.5).fill(t.accent).border(Color::WHITE, 1.5).show();
        self.close();

        self.xy_pad_input(&resp, value, pad, inner);
        let changed = (value[0] - was[0]).abs() > f32::EPSILON || (value[1] - was[1]).abs() > f32::EPSILON;
        if changed {
            self.again = true;
        }
        self.tell_name(&resp, "XY Pad");
        Response { changed, ..resp }
    }

    fn xy_pad_input(&mut self, resp: &Response, value: &mut [f32; 2], pad: f32, inner: f32) {
        if resp.hovered || resp.pressed {
            self.set_cursor(Cursor::Move);
        }
        if resp.pressed {
            self.follow_pointer();
        }
        if resp.double_clicked {
            *value = [0.5, 0.5];
            return;
        }
        if resp.pressed
            && let Some(p) = self.pointer()
        {
            let nx = ((p.x - resp.rect.x - pad) / inner).clamp(0.0, 1.0);
            let ny = (1.0 - (p.y - resp.rect.y - pad) / inner).clamp(0.0, 1.0);
            if self.input.mods.shift {
                value[0] = (value[0] + (nx - value[0]) * 0.25).clamp(0.0, 1.0);
                value[1] = (value[1] + (ny - value[1]) * 0.25).clamp(0.0, 1.0);
            } else {
                *value = [nx, ny];
            }
        }
        if resp.focused {
            let step = if self.input.mods.shift { 0.005 } else { 0.025 };
            if self.key(Key::Left, Mods::NONE) {
                value[0] = (value[0] - step).clamp(0.0, 1.0);
            } else if self.key(Key::Right, Mods::NONE) {
                value[0] = (value[0] + step).clamp(0.0, 1.0);
            } else if self.key(Key::Up, Mods::NONE) {
                value[1] = (value[1] + step).clamp(0.0, 1.0);
            } else if self.key(Key::Down, Mods::NONE) {
                value[1] = (value[1] - step).clamp(0.0, 1.0);
            }
        }
    }

    /// An interactive spline / envelope curve editor over `points` in `[0..=1, 0..=1]`.
    ///
    /// Drag any control point to sculpt the curve; double-click to insert a new point; right-click
    /// an interior point to remove it. Endpoints stay pinned to `x = 0.0` and `x = 1.0`.
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn curve_editor(&mut self, points: &mut Vec<[f32; 2]>, width: f32, height: f32) -> Response {
        if points.len() < 2 {
            *points = vec![[0.0, 0.2], [1.0, 0.8]];
        }
        let (w, h, pad, t) = (width.max(80.0), height.max(60.0), 10.0f32, self.theme);
        let (iw, ih) = ((w - pad * 2.0).max(1.0), (h - pad * 2.0).max(1.0));
        let was = points.clone();

        let resp = self.el().flow(Flow::Stack).size(w, h).radius(8.0).fill(t.panel).border(t.line_strong, 1.0).clip().sense().focusable().open();
        let mut grid = Path::new();
        for k in 1..4 {
            let (gx, gy) = (pad + iw * (k as f32 / 4.0), pad + ih * (k as f32 / 4.0));
            grid.move_to(gx, pad);
            grid.line_to(gx, pad + ih);
            grid.move_to(pad, gy);
            grid.line_to(pad + iw, gy);
        }
        self.el().size(w, h).outline(&grid, 1.0, t.line).show();

        let fill_path = build_curve_path(points, w, h, pad, true);
        let line_path = build_curve_path(points, w, h, pad, false);
        self.el().size(w, h).shape(&fill_path, t.accent.with_alpha(0.16)).show();
        self.el().size(w, h).outline(&line_path, round_pen(2.2), t.accent).show();

        let active_pt = self.active_curve_point(resp.id);
        for (i, &[nx, ny]) in points.iter().enumerate() {
            let (px, py) = (pad + nx.clamp(0.0, 1.0) * iw, pad + (1.0 - ny.clamp(0.0, 1.0)) * ih);
            let r = if active_pt == Some(i) { 5.5 } else { 4.5 };
            let fill = if active_pt == Some(i) { Color::WHITE } else { t.accent };
            self.el().place(Align::Start).offset(px - r, py - r).size(r * 2.0, r * 2.0).radius(r).fill(fill).border(Color::WHITE, 1.2).show();
        }
        self.close();

        self.curve_input(&resp, points, pad, iw, ih);
        let changed = *points != was;
        if changed {
            self.again = true;
        }
        Response { changed, ..resp }
    }

    fn active_curve_point(&self, id: Id) -> Option<usize> {
        let state = self.creative_state.as_deref()?.downcast_ref::<CreativeState>()?;
        state.curve_drag.filter(|(wid, _)| *wid == id).map(|(_, idx)| idx)
    }

    fn curve_input(&mut self, resp: &Response, points: &mut Vec<[f32; 2]>, pad: f32, iw: f32, ih: f32) {
        let Some(p) = self.pointer() else { return };
        let (lx, ly) = (p.x - resp.rect.x, p.y - resp.rect.y);
        let hit = points.iter().enumerate().find_map(|(i, &[nx, ny])| {
            let (px, py) = (pad + nx * iw, pad + (1.0 - ny) * ih);
            ((lx - px).hypot(ly - py) <= 11.0).then_some(i)
        });
        if resp.hovered && hit.is_some() {
            self.set_cursor(Cursor::Hand);
        }
        if resp.right_clicked
            && let Some(i) = hit
            && i > 0
            && i + 1 < points.len()
        {
            points.remove(i);
            return;
        }
        if resp.double_clicked && hit.is_none() {
            let nx = ((lx - pad) / iw).clamp(0.02, 0.98);
            let ny = (1.0 - (ly - pad) / ih).clamp(0.0, 1.0);
            let pos = points.partition_point(|pt| pt[0] < nx);
            points.insert(pos, [nx, ny]);
            return;
        }
        let down = self.input.down[0];
        let pressed = self.input.pressed[0];
        if resp.pressed && pressed && hit.is_some() {
            let state = self.creative_state.get_or_insert_with(|| Box::new(CreativeState::default())).downcast_mut::<CreativeState>().unwrap();
            state.curve_drag = hit.map(|i| (resp.id, i));
        }
        if !down {
            if let Some(state) = self.creative_state.as_deref_mut().and_then(|a| a.downcast_mut::<CreativeState>())
                && state.curve_drag.is_some_and(|(wid, _)| wid == resp.id)
            {
                state.curve_drag = None;
            }
            return;
        }
        let Some(idx) = self.active_curve_point(resp.id).filter(|&i| i < points.len()) else { return };
        self.follow_pointer();
        let ny = (1.0 - (ly - pad) / ih).clamp(0.0, 1.0);
        let nx = if idx == 0 {
            0.0
        } else if idx + 1 == points.len() {
            1.0
        } else {
            let (lo, hi) = (points[idx - 1][0] + 0.02, points[idx + 1][0] - 0.02);
            ((lx - pad) / iw).clamp(lo, hi.max(lo))
        };
        points[idx] = [nx, ny];
    }

    /// A multi-track keyframe timeline scrubber over `0.0..=duration`.
    ///
    /// Drag the top ruler to scrub `playhead`, drag diamond keyframes horizontally to re-time them,
    /// double-click a track lane to insert a keyframe, or right-click a keyframe to delete it.
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn timeline(&mut self, playhead: &mut f32, duration: f32, tracks: &mut [TimelineTrack], height: f32) -> Response {
        let dur = duration.max(0.01);
        let (t, header_w, ruler_h) = (self.theme, 108.0f32, 24.0f32);
        let (was_play, was_keys): (f32, Vec<Vec<f32>>) = (*playhead, tracks.iter().map(|tr| tr.keys.clone()).collect());
        let lane_h = ((height.max(80.0) - ruler_h) / tracks.len().max(1) as f32).clamp(22.0, 34.0);
        let total_h = ruler_h + lane_h * tracks.len().max(1) as f32;

        let avail_w = (self.available_size().w - header_w).max(120.0);
        let resp = self.el().flow(Flow::Stack).w(Length::Grow(1.0)).h(Length::Px(total_h)).radius(8.0).fill(t.panel).border(t.line_strong, 1.0).clip().sense().focusable().open();
        let lane_w = if resp.rect.w > header_w + 20.0 { resp.rect.w - header_w } else { avail_w };

        // Track rows + header column.
        self.column().grow().open();
        self.timeline_ruler(dur, header_w, ruler_h, lane_w);
        for (ti, track) in tracks.iter().enumerate() {
            self.timeline_row(ti, track, dur, header_w, lane_h, lane_w);
        }
        self.close();

        // Playhead vertical line + top cap.
        let px = header_w + (*playhead / dur).clamp(0.0, 1.0) * lane_w;
        self.el().place(Align::Start).offset(px - 1.0, 0.0).size(2.0, total_h).fill(t.accent).show();
        self.el().place(Align::Start).offset(px - 5.0, 2.0).size(10.0, 10.0).radius(3.0).fill(t.accent).show();
        self.close();

        self.timeline_input(&resp, playhead, dur, tracks, header_w, ruler_h, lane_h, lane_w);
        let changed = (*playhead - was_play).abs() > f32::EPSILON || tracks.iter().zip(&was_keys).any(|(tr, old)| tr.keys != *old);
        if changed {
            self.again = true;
        }
        Response { changed, ..resp }
    }

    fn timeline_ruler(&mut self, dur: f32, header_w: f32, ruler_h: f32, lane_w: f32) {
        let t = self.theme;
        let small = crate::text::Font { size: 10.0, ..t.font };
        self.row().w(Length::Grow(1.0)).h(Length::Px(ruler_h)).fill(t.raised).border_sides(t.line, (0.0, 0.0, 0.0, 1.0)).open();
        self.el().w(Length::Px(header_w)).h(Length::Px(ruler_h)).pad((8.0, 4.0)).text("Timeline", small.bold(), t.text_dim).show();
        self.el().flow(Flow::Stack).grow().h(Length::Px(ruler_h)).open();
        let ticks = 5usize;
        for k in 0..=ticks {
            let frac = k as f32 / ticks as f32;
            let x = (frac * lane_w).min((lane_w - 28.0).max(0.0));
            let label = format!("{:.1}s", frac * dur);
            self.el().place(Align::Start).offset(x + 2.0, 5.0).text(&label, small, t.text_faint).show();
        }
        self.close();
        self.close();
    }

    fn timeline_row(&mut self, ti: usize, track: &TimelineTrack, dur: f32, header_w: f32, lane_h: f32, lane_w: f32) {
        let t = self.theme;
        let small = crate::text::Font { size: 11.0, ..t.font };
        let stripe = if ti % 2 == 1 { t.raised.with_alpha(0.45) } else { Color::NONE };
        self.row().w(Length::Grow(1.0)).h(Length::Px(lane_h)).fill(stripe).border_sides(t.line, (0.0, 0.0, 0.0, 1.0)).open();
        self.row().w(Length::Px(header_w)).h(Length::Px(lane_h)).pad((8.0, 0.0)).gap(6.0).align(Align::Start, Align::Center).border_sides(t.line, (0.0, 0.0, 1.0, 0.0)).open();
        self.el().size(7.0, 7.0).radius(3.5).fill(track.color).show();
        self.el().text(&track.name, small, t.text).show();
        self.close();

        self.el().flow(Flow::Stack).grow().h(Length::Px(lane_h)).open();
        let (mut outer, mut inner) = (Path::new(), Path::new());
        outer.move_to(6.0, 0.0).line_to(12.0, 6.0).line_to(6.0, 12.0).line_to(0.0, 6.0).close();
        inner.move_to(6.0, 1.4).line_to(10.6, 6.0).line_to(6.0, 10.6).line_to(1.4, 6.0).close();
        for &kt in &track.keys {
            let x = (kt / dur).clamp(0.0, 1.0) * lane_w;
            self.el().place(Align::Start).offset(x - 6.0, lane_h * 0.5 - 6.0).size(12.0, 12.0).shape(&outer, Color::WHITE).show();
            self.el().place(Align::Start).offset(x - 6.0, lane_h * 0.5 - 6.0).size(12.0, 12.0).shape(&inner, track.color).show();
        }
        self.close();
        self.close();
    }

    #[allow(clippy::too_many_arguments)]
    fn timeline_input(&mut self, resp: &Response, playhead: &mut f32, dur: f32, tracks: &mut [TimelineTrack], header_w: f32, ruler_h: f32, lane_h: f32, lane_w: f32) {
        if resp.focused {
            let step = dur * if self.input.mods.shift { 0.01 } else { 0.05 };
            if self.key(Key::Left, Mods::NONE) {
                *playhead = (*playhead - step).clamp(0.0, dur);
            } else if self.key(Key::Right, Mods::NONE) {
                *playhead = (*playhead + step).clamp(0.0, dur);
            }
        }
        let Some(p) = self.pointer() else { return };
        let (lx, ly) = (p.x - resp.rect.x, p.y - resp.rect.y);
        let time_at = |x: f32| (((x - header_w) / lane_w).clamp(0.0, 1.0)) * dur;
        let hit_key = hit_timeline_key(tracks, lx, ly, header_w, ruler_h, lane_h, lane_w, dur);
        if resp.right_clicked
            && let Some((ti, ki)) = hit_key
        {
            tracks[ti].keys.remove(ki);
            return;
        }
        if resp.double_clicked && lx >= header_w && ly >= ruler_h && hit_key.is_none() {
            let ti = ((ly - ruler_h) / lane_h) as usize;
            if let Some(track) = tracks.get_mut(ti) {
                let kt = time_at(lx);
                let pos = track.keys.partition_point(|k| *k < kt);
                track.keys.insert(pos, kt);
            }
            return;
        }
        let (down, pressed) = (self.input.down[0], self.input.pressed[0]);
        if resp.pressed && pressed && hit_key.is_some() {
            let state = self.creative_state.get_or_insert_with(|| Box::new(CreativeState::default())).downcast_mut::<CreativeState>().unwrap();
            state.key_drag = hit_key.map(|(ti, ki)| (resp.id, ti, ki));
        }
        if !down {
            if let Some(state) = self.creative_state.as_deref_mut().and_then(|a| a.downcast_mut::<CreativeState>())
                && state.key_drag.is_some_and(|(wid, ..)| wid == resp.id)
            {
                state.key_drag = None;
            }
            return;
        }
        let dragging_key = self.creative_state.as_deref().and_then(|a| a.downcast_ref::<CreativeState>()).and_then(|s| s.key_drag).filter(|(wid, ..)| *wid == resp.id);
        if let Some((_, ti, ki)) = dragging_key {
            self.follow_pointer();
            if let Some(slot) = tracks.get_mut(ti).and_then(|tr| tr.keys.get_mut(ki)) {
                *slot = time_at(lx);
            }
        } else if resp.pressed && lx >= header_w {
            self.follow_pointer();
            *playhead = time_at(lx);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn hit_timeline_key(tracks: &[TimelineTrack], lx: f32, ly: f32, header_w: f32, ruler_h: f32, lane_h: f32, lane_w: f32, dur: f32) -> Option<(usize, usize)> {
    if lx < header_w || ly < ruler_h {
        return None;
    }
    let ti = ((ly - ruler_h) / lane_h) as usize;
    let track = tracks.get(ti)?;
    let cy = ruler_h + ti as f32 * lane_h + lane_h * 0.5;
    track.keys.iter().enumerate().find_map(|(ki, &kt)| {
        let kx = header_w + (kt / dur).clamp(0.0, 1.0) * lane_w;
        ((lx - kx).hypot(ly - cy) <= 9.0).then_some((ti, ki))
    })
}

/// Ensures `Rect` import stays used if needed across platforms.
const _: fn(Rect) = |_| {};

#[cfg(test)]
mod tests {
    use super::TimelineTrack;
    use crate::color::Color;
    use crate::geom::pt;
    use crate::testing::Trial;

    #[test]
    fn creative_controls_knob_xy_curve_and_timeline_interact_cleanly() {
        struct App {
            gain: f32,
            rects: [crate::geom::Rect; 4],
            xy: [f32; 2],
            curve: Vec<[f32; 2]>,
            playhead: f32,
            tracks: Vec<TimelineTrack>,
        }
        let app = App {
            gain: 0.5,
            rects: [crate::geom::Rect::EMPTY; 4],
            xy: [0.5, 0.5],
            curve: vec![[0.0, 0.1], [0.5, 0.7], [1.0, 0.9]],
            playhead: 1.0,
            tracks: vec![TimelineTrack::new("Opacity", Color::rgb(0x38bdf8), vec![0.5, 2.0]), TimelineTrack::new("Scale", Color::rgb(0xa855f7), vec![1.0, 3.0])],
        };
        let mut trial = Trial::new(app, |app, ui| {
            ui.column().grow().pad(12.0).gap(12.0).with(|ui| {
                ui.row().gap(12.0).with(|ui| {
                    app.rects[0] = ui.knob(&mut app.gain, 0.0..=1.0, 0.5).rect;
                    app.rects[1] = ui.xy_pad(&mut app.xy, 100.0).rect;
                    app.rects[2] = ui.curve_editor(&mut app.curve, 180.0, 100.0).rect;
                });
                app.rects[3] = ui.timeline(&mut app.playhead, 4.0, &mut app.tracks, 90.0).rect;
            });
        });
        let mid = |r: crate::geom::Rect| pt(r.x + r.w * 0.5, r.y + r.h * 0.5);
        // Drag knob upward -> increases gain; double-click -> resets to default 0.5.
        let kc = mid(trial.app.rects[0]);
        trial.drag(kc, pt(kc.x, kc.y - 30.0));
        assert!(trial.app.gain > 0.55, "gain={}", trial.app.gain);
        trial.double_click(kc);
        assert!((trial.app.gain - 0.5).abs() < 1e-4);

        // Click XY pad near upper-right corner.
        let xr = trial.app.rects[1];
        trial.click(pt(xr.x + xr.w * 0.85, xr.y + xr.h * 0.15));
        assert!(trial.app.xy[0] > 0.7 && trial.app.xy[1] > 0.7, "xy={:?}", trial.app.xy);

        // Double-click curve editor -> inserts a 4th control point.
        let before = trial.app.curve.len();
        let cr = trial.app.rects[2];
        trial.double_click(pt(cr.x + cr.w * 0.25, cr.y + cr.h * 0.5));
        assert_eq!(trial.app.curve.len(), before + 1);

        // Click timeline ruler -> scrubs playhead.
        let tr = trial.app.rects[3];
        trial.click(pt(tr.x + tr.w * 0.75, tr.y + 12.0));
        assert!((trial.app.playhead - 1.0).abs() > 0.1, "playhead={}", trial.app.playhead);
    }
}
