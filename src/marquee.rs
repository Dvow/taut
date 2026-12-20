//! Reusable rubber-band (marquee) selection with automatic scroll-edge auto-scrolling.
//!
//! Works with [`Ui::rows`], [`Ui::tile_grid`], [`Ui::table`], [`Ui::tree_table`], or any scroll
//! container with `.sense()`. State lives in [`Marquee`] on the app; unused, zero bytes of this
//! module are compiled in.
use crate::color::Color;
use crate::event::{Key, Mods};
use crate::geom::{Point, Rect, pt, rect};
use crate::id::Id;
use crate::ui::{Anchor, Response, Ui};

/// Drag threshold in logical units before a press turns into a marquee selection.
const DRAG_THRESHOLD: f32 = 4.0;
/// Salt distinguishing the marquee overlay layer from the container's own id.
const MARQUEE_LAYER: Id = 0x6d61_7271_7565_6501;

/// App-owned rubber-band selection state passed to [`Ui::marquee`].
#[derive(Clone, Debug, Default)]
pub struct Marquee {
    /// Content-space point where the primary press began.
    anchor: Option<Point>,
    /// Whether the drag crossed [`DRAG_THRESHOLD`].
    dragging: bool,
    /// Modifier keys held when the drag began.
    mods: Mods,
}

impl Marquee {
    /// Whether a rubber-band selection drag is currently active.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.dragging
    }

    /// Cancels any active or pending marquee drag.
    pub fn cancel(&mut self) {
        self.anchor = None;
        self.dragging = false;
        self.mods = Mods::NONE;
    }
}

/// Active or just-finished rubber-band selection reported by [`Ui::marquee`].
#[derive(Clone, Copy, Debug, PartialEq)]
#[must_use]
pub struct MarqueeDrag {
    /// Selection bounds in the container's **content coordinates** (including its scroll offset),
    /// ready to intersect with virtualized row/tile coordinates even while auto-scrolling.
    pub content: Rect,
    /// Visible portion of the selection rectangle in **viewport-local coordinates**, clipped to
    /// the container.
    pub viewport: Rect,
    /// Modifiers held when the drag began (e.g. `Ctrl` to add/toggle selection).
    pub mods: Mods,
    /// `true` on the first run the pointer passed the drag threshold.
    pub started: bool,
    /// `true` on the run the mouse button was released.
    pub finished: bool,
}

impl Ui {
    /// Tracks a rubber-band (marquee) selection drag inside `area` (a `.sense()` box or scroll
    /// container), draws the translucent accent overlay while dragging, and auto-scrolls when
    /// dragged near `area`'s edges via [`edge_auto_scroll`](Self::edge_auto_scroll).
    ///
    /// Press `Escape` while dragging to cancel cleanly. Returns `Some(MarqueeDrag)` while the
    /// rubber band is active and once more with `finished: true` when released.
    pub fn marquee(&mut self, area: &Response, state: &mut Marquee) -> Option<MarqueeDrag> {
        let scroll = self.scroll_state(area);
        let ptr = self.pointer();
        if area.hovered
            && self.input.pressed[0]
            && let Some(at) = ptr
        {
            state.anchor = Some(pt(at.x - area.rect.x + scroll.offset[0], at.y - area.rect.y + scroll.offset[1]));
            state.dragging = false;
            state.mods = self.mods();
        }
        let anchor = state.anchor?;
        if self.key(Key::Escape, Mods::NONE) {
            state.cancel();
            return None;
        }
        let down = self.input.down[0];
        let released = self.input.released[0] || !down;
        let Some(at) = ptr else {
            if released {
                state.cancel();
            }
            return None;
        };
        let current = pt(at.x - area.rect.x + scroll.offset[0], at.y - area.rect.y + scroll.offset[1]);
        let started = !state.dragging;
        if started && (current.x - anchor.x).hypot(current.y - anchor.y) < DRAG_THRESHOLD {
            if released {
                state.cancel()
            } else {
                self.follow_pointer()
            }
            return None;
        }
        state.dragging = true;
        if down {
            self.follow_pointer();
            self.edge_auto_scroll(area, true);
        }
        let content = span_rect(anchor, current);
        let viewport = clip_viewport(content, scroll.offset, area.rect);
        let mods = state.mods;
        if down && viewport.w > 0.0 && viewport.h > 0.0 {
            let accent = self.theme.accent;
            let corner = pt(area.rect.x + viewport.x, area.rect.y + viewport.y);
            self.layer(area.id ^ MARQUEE_LAYER, Anchor::At(corner), false, Color::NONE);
            self.el().size(viewport.w, viewport.h).fill(accent.with_alpha(0.14)).border(accent, 1.0).radius(2.0).open();
            self.close();
        }
        if released {
            state.cancel();
            self.rerun();
        }
        Some(MarqueeDrag { content, viewport, mods, started, finished: released })
    }
}

fn span_rect(a: Point, b: Point) -> Rect {
    rect(a.x.min(b.x), a.y.min(b.y), (b.x - a.x).abs(), (b.y - a.y).abs())
}

fn clip_viewport(content: Rect, offset: [f32; 2], bounds: Rect) -> Rect {
    let x0 = (content.x - offset[0]).clamp(0.0, bounds.w);
    let y0 = (content.y - offset[1]).clamp(0.0, bounds.h);
    let x1 = (content.right() - offset[0]).clamp(0.0, bounds.w);
    let y1 = (content.bottom() - offset[1]).clamp(0.0, bounds.h);
    rect(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Button, Event};
    use crate::layout::Length;
    use crate::testing::Trial;
    use std::time::Duration;

    #[test]
    fn marquee_selects_in_content_coords_auto_scrolls_and_cancels_on_escape() {
        #[derive(Default)]
        struct App {
            marquee: Marquee,
            last: Option<MarqueeDrag>,
            saw_started: bool,
            saw_finished: bool,
            scroll_y: f32,
        }
        let mut trial = Trial::new(App::default(), |app, ui| {
            let box_resp = ui.column().grow().scroll().sense().with(|ui| {
                let (font, text) = (ui.theme.font, ui.theme.text);
                let rows = ui.rows(200, 24.0);
                for row in rows {
                    ui.el().h(Length::Px(24.0)).text(&format!("Item {row}"), font, text).show();
                }
                ui.close();
            });
            app.scroll_y = ui.scroll_state(&box_resp).offset[1];
            app.last = ui.marquee(&box_resp, &mut app.marquee);
            if let Some(drag) = app.last {
                app.saw_started |= drag.started;
                app.saw_finished |= drag.finished;
            }
        });
        trial.resize(300.0, 200.0, 1.0);

        // Press and drag down to the bottom edge.
        trial.event(Event::Move(pt(20.0, 20.0)));
        trial.event(Event::Press(Button::Left, Mods::CTRL));
        assert!(trial.app.last.is_none(), "below drag threshold");

        trial.event(Event::Move(pt(140.0, 192.0)));
        let drag = trial.app.last.expect("marquee active");
        assert!(trial.app.saw_started && !drag.finished && drag.mods == Mods::CTRL);
        assert!(drag.content.w >= 119.0 && drag.content.h >= 170.0);

        // Edge auto-scroll advances scroll_y when time ticks while dragging near bottom edge.
        let before = trial.app.scroll_y;
        trial.wait(Duration::from_millis(20));
        trial.run();
        assert!(trial.app.scroll_y > before, "expected edge auto-scroll: before={before} after={}", trial.app.scroll_y);

        // Releasing finishes cleanly and sets finished = true once.
        trial.event(Event::Release(Button::Left));
        assert!(!trial.app.marquee.is_active());
        assert!(trial.app.saw_finished);

        // Escape cancels an active marquee cleanly.
        trial.event(Event::Move(pt(30.0, 30.0)));
        trial.event(Event::Press(Button::Left, Mods::NONE));
        trial.event(Event::Move(pt(90.0, 90.0)));
        assert!(trial.app.marquee.is_active());
        trial.event(Event::Key(Key::Escape, Mods::NONE));
        assert!(!trial.app.marquee.is_active());
        assert!(trial.app.last.is_none());
    }
}
