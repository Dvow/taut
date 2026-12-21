//! Frameless windows and window state (minimized, maximized, full screen), the same on every
//! system.
//!
//! A frameless window has no system frame (`Window { frameless: true, .. }` for the first,
//! [`ui.frameless_window`](Ui::frameless_window) for another). Use [`Ui::title_bar`] for a
//! composable frameless header with arbitrary user widgets and built-in Minimize, Maximize/Restore,
//! and Close controls, or drop [`Ui::window_controls`] into any custom row of your own:
//!
//! ```no_run
//! use taut::{Length, Ui, Window};
//!
//! let mut search = String::new();
//! taut::run(Window { title: "Notes", frameless: true, ..Default::default() }, move |ui| {
//!     let line = ui.theme.line;
//!     ui.column().grow().open();
//!     ui.title_bar().border_bottom(line).show(|ui| {
//!         if ui.button("File").clicked {}
//!         ui.label("Notes");
//!         ui.spacer();
//!         ui.row().w(Length::Px(220.0)).open();
//!         ui.text_box(&mut search, "Search...");
//!         ui.close();
//!         ui.spacer();
//!     });
//!     ui.close();
//! });
//! ```
//!
//! On Windows, the Maximize/Restore button is registered automatically with
//! [`Ui::set_maximize_button`] so Windows 11 Snap Layouts appear on hover. On macOS,
//! `Window { frameless: true, .. }` hides the native traffic light buttons automatically so
//! custom controls do not overlap them. On X11 and Wayland, dragging empty title-bar space starts
//! a native compositor move and double-clicking toggles maximize.
//!
//! [`hit_test`](Ui::hit_test) says, the same on every system, what the pointer grips at a
//! point: an edge, the title bar, the maximize button, or nothing. The window's host asks, and
//! has the system move or resize. The bar is that box only, not what lies on it: a button in it
//! works as ever, and so does everything while a menu or dialog is open over it.
//!
//! Any window, frameless or not, can go full screen
//! ([`set_full_screen`](Ui::set_full_screen)) and back.
use crate::accessibility::Role;
use crate::canvas::coverage;
use crate::color::Color;
use crate::event::Cursor;
use crate::geom::{Insets, Point};
use crate::id::Id;
use crate::layout::{Align, Length};
use crate::paint::Mask;
use crate::path::Path;
use crate::ui::{Icon, Response, Ui};

/// Default title bar height and window-control button width, in logical units (shared with
/// Wayland client-side decorations in `decorations.rs`).
pub(crate) const HIGH: i32 = 34;
pub(crate) const BUTTON: f32 = 44.0;

/// The four window-control glyphs in a 16 by 16 square: minimize line, maximize square, restore
/// overlapping squares, and close cross.
pub(crate) const MINIMIZE: Icon = Icon::line("M4 8.5h8");
pub(crate) const FILL: Icon = Icon::line("M4.5 4.5h7v7h-7z");
pub(crate) const BACK: Icon = Icon::line("M4.5 6.5h5v5h-5zM6.5 6.5V4.5h5v5h-2");
pub(crate) const CLOSE: Icon = Icon::line("M4.5 4.5l7 7M11.5 4.5l-7 7");

/// Builds each window-control glyph path directly so frameless windows and Wayland CSD render
/// crisp vector icons without pulling in the SVG path parser.
fn lines(icon: Icon) -> Path {
    let mut path = Path::new();
    match icon.path {
        shape if shape == MINIMIZE.path => _ = path.move_to(4.0, 8.5).line_to(12.0, 8.5),
        shape if shape == FILL.path => _ = path.move_to(4.5, 4.5).line_to(11.5, 4.5).line_to(11.5, 11.5).line_to(4.5, 11.5).close(),
        shape if shape == BACK.path => {
            path.move_to(4.5, 6.5).line_to(9.5, 6.5).line_to(9.5, 11.5).line_to(4.5, 11.5).close();
            path.move_to(6.5, 6.5).line_to(6.5, 4.5).line_to(11.5, 4.5).line_to(11.5, 9.5).line_to(9.5, 9.5);
        }
        _ => _ = path.move_to(4.5, 4.5).line_to(11.5, 11.5).move_to(11.5, 4.5).line_to(4.5, 11.5),
    }
    path
}

/// Rasterizes one window-control glyph at `px` by `px` pixels, cached by `Ui` in `ui.masks`.
pub(crate) fn drawn(icon: Icon, px: usize) -> Mask {
    Mask { width: px, cover: coverage(&lines(icon), px as f32 / icon.view, icon.stroke, (0, 0), px, px) }
}

/// Draws a single window-control button (minimize, maximize/restore, or close) using the
/// hand-built glyph drawer and `ui.masks` cache; shared with Wayland CSD (`decorations.rs`).
pub(crate) fn control_button(ui: &mut Ui, icon: Icon, label: &str, size: [f32; 2], closes: bool, ink: Color) -> Response {
    let t = ui.theme;
    ui.shows.icon.get_or_insert(drawn);
    let state = ui.press(ui.next_id());
    let (fill, ink) = match (state.pressed, state.hovered, closes) {
        (true, _, true) => (t.red.with_alpha(0.85), Color::WHITE),
        (false, true, true) => (t.red, Color::WHITE),
        (true, _, false) => (t.selected, t.text),
        (false, true, false) => (t.hover, t.text),
        _ => (Color::NONE, ink),
    };
    ui.el().size(size[0], size[1]).align(Align::Center, Align::Center).fill(fill).sense().focusable().open();
    ui.el().drawn_icon(icon, 16.0, ink).show();
    ui.close();
    ui.tell(&state, Role::Button, None, label);
    state
}

/// Responses from the Minimize, Maximize/Restore, and Close buttons drawn by
/// [`Ui::window_controls`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct WindowControlsResponse {
    /// The Minimize button (`Response::default()` when hidden).
    pub minimize: Response,
    /// The Maximize / Restore button (`Response::default()` when hidden).
    pub maximize: Response,
    /// The Close button (`Response::default()` when hidden).
    pub close: Response,
}

/// Builder for frameless window control buttons (Minimize, Maximize/Restore, Close), returned by
/// [`Ui::window_controls`].
///
/// Works out of the box with no icon renderer or SVG feature configured; glyph masks are cached
/// per `(glyph, pixel size)`. Automatically wires [`Ui::set_maximize_button`] for Windows 11
/// Snap Layouts, swaps Maximize and Restore glyphs from [`Ui::maximized`], dims glyphs while the
/// window is unfocused, and registers button accessibility labels.
#[must_use = "window controls are only in the window once .show() is called"]
pub struct WindowControls<'a> {
    ui: &'a mut Ui,
    width: f32,
    height: f32,
    minimize: bool,
    maximize: bool,
    close: bool,
    intercept_close: bool,
}

impl std::fmt::Debug for WindowControls<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowControls")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("minimize", &self.minimize)
            .field("maximize", &self.maximize)
            .field("close", &self.close)
            .field("intercept_close", &self.intercept_close)
            .finish()
    }
}

impl<'a> WindowControls<'a> {
    /// Width of each button in logical units (default `44.0`).
    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }
    /// Height of each button in logical units (default `34.0`).
    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }
    /// Width and height of each button in logical units.
    pub fn size(mut self, width: f32, height: f32) -> Self {
        (self.width, self.height) = (width, height);
        self
    }
    /// Whether to include the Minimize button (default `true`).
    pub fn minimize(mut self, show: bool) -> Self {
        self.minimize = show;
        self
    }
    /// Whether to include the Maximize / Restore button (default `true`).
    pub fn maximize(mut self, show: bool) -> Self {
        self.maximize = show;
        self
    }
    /// Whether to include the Close button (default `true`).
    pub fn close(mut self, show: bool) -> Self {
        self.close = show;
        self
    }
    /// When `true`, clicking Close does not call [`Ui::quit`] automatically, letting the app
    /// inspect `response.close.clicked` (for example to confirm unsaved changes).
    pub fn intercept_close(mut self, intercept: bool) -> Self {
        self.intercept_close = intercept;
        self
    }
    /// Places the window control buttons into the current row and handles their default actions.
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn show(self) -> WindowControlsResponse {
        let t = self.ui.theme;
        let ink = if self.ui.window_focused() { t.text } else { t.text_faint };
        let size = [self.width.max(1.0), self.height.max(1.0)];
        self.ui.row().gap(0.0).align(Align::Start, Align::Center).open();
        let minimize = if self.minimize {
            let resp = control_button(self.ui, MINIMIZE, "Minimize", size, false, ink);
            if resp.clicked {
                self.ui.minimize();
            }
            resp
        } else {
            Response::default()
        };
        let maximize = if self.maximize {
            let maxed = self.ui.maximized();
            let (icon, label) = if maxed { (BACK, "Restore") } else { (FILL, "Maximize") };
            let resp = control_button(self.ui, icon, label, size, false, ink);
            self.ui.set_maximize_button(&resp);
            if resp.clicked {
                self.ui.set_maximized(!maxed);
            }
            resp
        } else {
            Response::default()
        };
        let close = if self.close {
            let resp = control_button(self.ui, CLOSE, "Close", size, true, ink);
            if resp.clicked && !self.intercept_close {
                self.ui.quit();
            }
            resp
        } else {
            Response::default()
        };
        self.ui.close();
        WindowControlsResponse { minimize, maximize, close }
    }
}

/// Responses from [`Ui::title_bar`]: the draggable title-bar box and its window control buttons.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct TitleBarResponse {
    /// The outer bar container (already registered with [`Ui::set_title_bar`]).
    pub bar: Response,
    /// Responses for the Minimize, Maximize/Restore, and Close buttons.
    pub controls: WindowControlsResponse,
}

/// Builder for a composable frameless title bar, returned by [`Ui::title_bar`].
///
/// Renders a full-width draggable bar (`ui.set_title_bar`), runs your closure inside a flexible
/// left-to-right content area (accepting menus, tabs, search inputs, breadcrumbs, spacers, etc.),
/// and appends flush right-aligned [`Ui::window_controls`]. Empty bar space and non-interactive
/// labels drag the window (`HitTest::TitleBar`), interactive widgets remain clickable
/// (`HitTest::Client`), and the Maximize/Restore button enables Windows 11 Snap Layouts
/// (`HitTest::MaximizeButton`).
///
/// On macOS, `Window { frameless: true, .. }` hides the native traffic lights automatically so
/// custom controls never overlap them.
#[must_use = "a title bar is only in the window once .show(...) is called"]
pub struct TitleBar<'a> {
    ui: &'a mut Ui,
    height: f32,
    button_width: f32,
    fill: Option<Color>,
    gradient: Option<(Color, Color)>,
    border_bottom: Color,
    pad: Insets,
    gap: Option<f32>,
    minimize: bool,
    maximize: bool,
    close: bool,
    intercept_close: bool,
}

impl std::fmt::Debug for TitleBar<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TitleBar")
            .field("height", &self.height)
            .field("button_width", &self.button_width)
            .field("fill", &self.fill)
            .field("gradient", &self.gradient)
            .field("border_bottom", &self.border_bottom)
            .field("pad", &self.pad)
            .field("gap", &self.gap)
            .finish()
    }
}

impl<'a> TitleBar<'a> {
    /// Bar height in logical units (default `34.0`). Window controls match the bar height.
    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }
    /// Width of each window-control button in logical units (default `44.0`).
    pub fn button_width(mut self, width: f32) -> Self {
        self.button_width = width;
        self
    }
    /// Background fill colour (default `ui.theme.panel`; pass [`Color::NONE`] for translucent
    /// Mica/Acrylic/vibrancy headers).
    pub fn fill(mut self, color: Color) -> Self {
        self.fill = Some(color);
        self.gradient = None;
        self
    }
    /// Horizontal gradient background across the bar, from `left` to `right`.
    pub fn gradient(mut self, left: Color, right: Color) -> Self {
        self.gradient = Some((left, right));
        self
    }
    /// Optional 1 px hairline border along the bottom edge of the bar (default none).
    pub fn border_bottom(mut self, color: Color) -> Self {
        self.border_bottom = color;
        self
    }
    /// Padding around the user content area (default `10.0` left, `8.0` right; never offsets the
    /// flush right-hand window controls).
    pub fn pad(mut self, pad: impl Into<Insets>) -> Self {
        self.pad = pad.into();
        self
    }
    /// Gap between items inside the user content area (default `ui.theme.gap`).
    pub fn gap(mut self, gap: f32) -> Self {
        self.gap = Some(gap);
        self
    }
    /// Whether to include the Minimize button (default `true`).
    pub fn minimize(mut self, show: bool) -> Self {
        self.minimize = show;
        self
    }
    /// Whether to include the Maximize / Restore button (default `true`).
    pub fn maximize(mut self, show: bool) -> Self {
        self.maximize = show;
        self
    }
    /// Whether to include the Close button (default `true`).
    pub fn close(mut self, show: bool) -> Self {
        self.close = show;
        self
    }
    /// When `true`, clicking Close does not call [`Ui::quit`] automatically; inspect
    /// `response.controls.close.clicked` instead.
    pub fn intercept_close(mut self, intercept: bool) -> Self {
        self.intercept_close = intercept;
        self
    }
    /// Builds the title bar, runs `body` inside its content area, appends the window controls,
    /// and registers the bar with [`Ui::set_title_bar`].
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn show(self, body: impl FnOnce(&mut Ui)) -> TitleBarResponse {
        let t = self.ui.theme;
        let has_border = !self.border_bottom.is_none();
        let mut frame = self.ui.row().w(Length::Grow(1.0)).h(Length::Px(self.height)).align(Align::Start, Align::Start).sense();
        frame = match (self.gradient, self.fill) {
            (Some((left, right)), _) => frame.gradient_across(left, right),
            (None, Some(color)) => frame.fill(color),
            (None, None) => frame.fill(t.panel),
        };
        if has_border {
            let line = Insets { bottom: 1.0, ..Insets::ZERO };
            frame = frame.pad(line).border_sides(self.border_bottom, line);
        }
        let bar = frame.open();
        let gap = self.gap.unwrap_or(t.gap);
        self.ui.row().grow().h(Length::Grow(1.0)).shrink(1).clip().pad(self.pad).gap(gap).align(Align::Start, Align::Center).open();
        body(self.ui);
        self.ui.close();
        let ctrl_h = if has_border { (self.height - 1.0).max(1.0) } else { self.height };
        let controls = self.ui.window_controls().size(self.button_width, ctrl_h).minimize(self.minimize).maximize(self.maximize).close(self.close).intercept_close(self.intercept_close).show();
        self.ui.close();
        self.ui.set_title_bar(&bar);
        TitleBarResponse { bar, controls }
    }
}

/// How near an edge of a frameless window the pointer grips it, in units; and how near an
/// edge's end it is the corner.
const EDGE: f32 = 6.0;
const CORNER: f32 = 16.0;

/// What the pointer is over in its window at a point: a hit test.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum HitTest {
    /// Nothing: the point belongs to the UI.
    #[default]
    Client,
    /// The title bar, which moves the window.
    TitleBar,
    /// The maximize/restore button in a custom title bar (enables Windows 11 Snap Layouts).
    MaximizeButton,
    /// An edge that resizes the window: left (-1) or right (1), top (-1) or bottom (1), 0 for
    /// neither. A corner is both.
    Edge(i8, i8),
}

impl HitTest {
    /// The pointer shape over it, where the UI does not choose one: arrows along the edge.
    pub fn cursor(self) -> Option<Cursor> {
        match self {
            HitTest::Edge(_, 0) => Some(Cursor::ResizeX),
            HitTest::Edge(0, _) => Some(Cursor::ResizeY),
            HitTest::Edge(across, down) => Some(if across == down { Cursor::ResizeDown } else { Cursor::ResizeUp }),
            _ => None,
        }
    }
}

/// The window's state beyond its place, and what its app asked since the host last took it.
#[derive(Default)]
pub(crate) struct WindowState {
    /// The box that moves the window, as named this run; 0 if none.
    pub title_bar: Id,
    /// The box acting as the maximize/restore button (Windows 11 Snap Layouts); 0 if none.
    pub maximize_button: Id,
    /// Full screen.
    full_screen: bool,
    /// Requests: minimize; maximize or restore; full screen or back.
    request_minimize: bool,
    request_maximize: Option<bool>,
    request_full_screen: Option<bool>,
}

/// Which end of a span `long` a point is within `reach` of: start (-1), end (1), or neither
/// (0).
fn end(at: f32, long: f32, reach: f32) -> i8 {
    (at >= long - reach) as i8 - (at < reach) as i8
}

/// Windows without a system frame: the title bar, and what its buttons do.
impl Ui {
    // ---- for the app ----

    /// Composable Minimize, Maximize/Restore, and Close window controls for frameless windows.
    ///
    /// Drop into any custom header row alongside tabs, menus, gradients, or search boxes. Call
    /// [`.show()`](WindowControls::show) to place them. No SVG/icon renderer setup is required;
    /// Windows 11 Snap Layouts (`set_maximize_button`) and accessibility labels are wired
    /// automatically.
    ///
    /// ```no_run
    /// # use taut::{Align, Length, Ui};
    /// # fn header(ui: &mut Ui) {
    /// let bar = ui.row().w(Length::Grow(1.0)).h(Length::Px(36.0)).sense().open();
    /// ui.label("Custom header");
    /// ui.spacer();
    /// let controls = ui.window_controls().height(36.0).intercept_close(true).show();
    /// ui.close();
    /// ui.set_title_bar(&bar);
    /// if controls.close.clicked {
    ///     ui.quit();
    /// }
    /// # }
    /// ```
    pub fn window_controls(&mut self) -> WindowControls<'_> {
        WindowControls { ui: self, width: BUTTON, height: HIGH as f32, minimize: true, maximize: true, close: true, intercept_close: false }
    }
    /// Composable frameless title bar that registers [`set_title_bar`](Self::set_title_bar),
    /// renders arbitrary user widgets in a flexible content row, and appends right-aligned
    /// [`window_controls`](Self::window_controls).
    ///
    /// Call [`.show(|ui| { ... })`](TitleBar::show) to populate the bar with menus, titles,
    /// tabs, search boxes, or spacers.
    ///
    /// ```no_run
    /// # use taut::{Length, Ui};
    /// # fn header(ui: &mut Ui, search: &mut String) {
    /// let line = ui.theme.line;
    /// ui.title_bar().height(38.0).border_bottom(line).show(|ui| {
    ///     let _ = ui.button("File");
    ///     ui.label("Taut Studio");
    ///     ui.spacer();
    ///     ui.row().w(Length::Px(220.0)).open();
    ///     ui.text_box(search, "Search commands...");
    ///     ui.close();
    ///     ui.spacer();
    /// });
    /// # }
    /// ```
    pub fn title_bar(&mut self) -> TitleBar<'_> {
        TitleBar {
            ui: self,
            height: HIGH as f32,
            button_width: BUTTON,
            fill: None,
            gradient: None,
            border_bottom: Color::NONE,
            pad: Insets { left: 10.0, top: 0.0, right: 8.0, bottom: 0.0 },
            gap: None,
            minimize: true,
            maximize: true,
            close: true,
            intercept_close: false,
        }
    }

    /// Makes this box move the window: the title bar of a frameless window, or any box in a
    /// framed one. Call every run, on a box that senses the pointer (`.sense()`). A press on
    /// the box itself, not on what lies on it, grips the window; a double press maximizes or
    /// restores.
    pub fn set_title_bar(&mut self, of: &Response) {
        self.window_state.title_bar = of.id;
    }
    /// Marks this button as the custom title bar's maximize/restore button so Windows 11 shows
    /// its native Snap Layouts flyout on hover while keeping clicks and hover states working in
    /// the UI. Call every run on a box that senses the pointer (`.sense()`).
    pub fn set_maximize_button(&mut self, of: &Response) {
        self.window_state.maximize_button = of.id;
    }
    /// Minimizes the window, as a custom title bar's button does.
    /// [`window_minimized`](Self::window_minimized) then says so, and
    /// [`bring_to_front`](Self::bring_to_front) restores it.
    pub fn minimize(&mut self) {
        self.window_state.request_minimize = true;
    }
    /// Maximizes the window, or restores it. (Not while full screen.)
    pub fn set_maximized(&mut self, on: bool) {
        self.window_state.request_maximize = Some(on);
    }
    /// Whether the window is maximized. The user can change it too; the UI reruns when it does.
    pub fn maximized(&self) -> bool {
        self.window_placement().is_some_and(|place| place.maximized)
    }
    /// Makes the window full screen (no frame, nothing of the system's beside it), or restores
    /// it. ([`window_placement`](Self::window_placement) still says where it goes back to.)
    pub fn set_full_screen(&mut self, on: bool) {
        self.window_state.request_full_screen = Some(on);
    }
    /// Whether the window is full screen. The UI reruns when it changes.
    pub fn full_screen(&self) -> bool {
        self.window_state.full_screen
    }

    // ---- for the part that runs the window ----

    /// Whether the app asked to minimize the window; reset by asking.
    pub fn take_minimize(&mut self) -> bool {
        std::mem::take(&mut self.window_state.request_minimize)
    }
    /// Whether the app asked to maximize or restore the window; reset by asking.
    pub fn take_maximized(&mut self) -> Option<bool> {
        self.window_state.request_maximize.take()
    }
    /// Whether the app asked for full screen or back; reset by asking.
    pub fn take_full_screen(&mut self) -> Option<bool> {
        self.window_state.request_full_screen.take()
    }
    /// For the window's host: whether the window is full screen now. Returns whether that is
    /// news (then the UI should run, for the app to hear).
    pub fn full_screen_now(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.window_state.full_screen, on) != on
    }

    /// What the pointer grips at `at`: asked by the window's host at every pointer move and
    /// press, before the UI gets it. `sized` says whether the window resizes by its own edges
    /// there (a frameless window does, unless maximized). Anything but `Client` belongs to the
    /// window, not the UI: the pointer has left the UI, and a press moves or resizes the
    /// window. A full-screen window grips nowhere.
    pub fn hit_test(&self, at: Point, sized: bool) -> HitTest {
        if self.window_state.full_screen {
            return HitTest::Client;
        }
        let (size, title_bar, max_btn) = (self.size(), self.window_state.title_bar, self.window_state.maximize_button);
        // An edge, near one; a corner, near an edge's end.
        let (across, down) = (end(at.x, size.w, EDGE), end(at.y, size.h, EDGE));
        if sized && (across, down) != (0, 0) {
            let (across, down) = (if across == 0 { end(at.x, size.w, CORNER) } else { across }, if down == 0 { end(at.y, size.h, CORNER) } else { down });
            return HitTest::Edge(across, down);
        }
        // The maximize button or title bar, where it is the topmost box there that senses the pointer.
        let on = self.visible_boxes.hits.iter().rfind(|(_, area)| area.contains(at)).map_or(0, |(id, _)| *id);
        if max_btn != 0 && on == max_btn {
            HitTest::MaximizeButton
        } else if title_bar != 0 && on == title_bar {
            HitTest::TitleBar
        } else {
            HitTest::Client
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::{Size, pt};
    use crate::platform::{LocalClipboard, WindowPlacement};
    use crate::text::BuiltInFont;
    use crate::{Length, Rect};

    /// The test app's state: whether it names a title bar, whether a menu is open, and where
    /// its bar and its button are.
    #[derive(Default)]
    struct App {
        no_strip: bool,
        asking: bool,
        strip: Rect,
        button: Rect,
    }

    /// A window with its own title bar across the top, a button at the bar's end, and a page
    /// below.
    fn describe(app: &mut App, ui: &mut Ui) {
        let strip = ui.row().h(Length::Px(30.0)).sense().open();
        ui.label("A title");
        ui.spacer();
        app.button = ui.button("Close").rect;
        ui.close();
        if !app.no_strip {
            ui.set_title_bar(&strip);
        }
        app.strip = strip.rect;
        ui.column().grow().open();
        ui.button("On the page");
        ui.close();
        if app.asking {
            ui.dialog();
            ui.label("Answer this first");
            ui.close();
        }
    }

    /// A 400 by 300 UI, described twice so every box knows its place.
    fn window(app: &mut App) -> Ui {
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 400.0, h: 300.0 }, 1.0);
        ui.run(&mut |ui| describe(app, ui));
        ui.run(&mut |ui| describe(app, ui));
        ui
    }

    #[test]
    fn a_window_is_taken_hold_of_by_its_strip_and_not_by_what_lies_on_it() {
        let mut app = App::default();
        let mut ui = window(&mut app);
        let (strip, button) = (app.strip, app.button);
        assert!(strip.w == 400.0 && strip.h == 30.0 && button.w > 0.0, "{strip:?} {button:?}");
        // The bar itself, also where its title is; not its button, nor the page below.
        assert_eq!([pt(200.0, 15.0), pt(20.0, 15.0)].map(|at| ui.hit_test(at, false)), [HitTest::TitleBar; 2]);
        let on_button = pt(button.x + button.w / 2.0, button.y + button.h / 2.0);
        assert_eq!([on_button, pt(200.0, 150.0), pt(20.0, 60.0)].map(|at| ui.hit_test(at, false)), [HitTest::Client; 3]);
        // Under a dialog, nothing is the bar: the press is the dialog's.
        app.asking = true;
        ui.run(&mut |ui| describe(&mut app, ui));
        assert_eq!(ui.hit_test(pt(200.0, 15.0), false), HitTest::Client);
        app.asking = false;
        ui.run(&mut |ui| describe(&mut app, ui));
        assert_eq!(ui.hit_test(pt(200.0, 15.0), false), HitTest::TitleBar);
        // An app that stops naming a bar has none from then on.
        app.no_strip = true;
        ui.run(&mut |ui| describe(&mut app, ui));
        assert_eq!(ui.hit_test(pt(200.0, 15.0), false), HitTest::Client);
    }

    #[test]
    fn a_bare_window_is_sized_by_its_edges_and_corners() {
        let ui = window(&mut App::default());
        let grip = |x: f32, y: f32| ui.hit_test(pt(x, y), true);
        // Each edge, as far in as it reaches, and just past that.
        assert_eq!([grip(0.0, 150.0), grip(5.9, 150.0), grip(399.9, 150.0), grip(394.0, 150.0)], [HitTest::Edge(-1, 0), HitTest::Edge(-1, 0), HitTest::Edge(1, 0), HitTest::Edge(1, 0)]);
        assert_eq!([grip(200.0, 0.0), grip(200.0, 5.9), grip(200.0, 299.9), grip(200.0, 294.0)], [HitTest::Edge(0, -1), HitTest::Edge(0, -1), HitTest::Edge(0, 1), HitTest::Edge(0, 1)]);
        assert_eq!([grip(6.0, 150.0), grip(393.9, 150.0), grip(200.0, 293.9)], [HitTest::Client; 3]);
        // The top edge lies over the bar, which starts where the edge ends.
        assert_eq!([grip(200.0, 6.0), grip(200.0, 29.0)], [HitTest::TitleBar; 2]);
        // Corners: where two edges meet, and each edge's end.
        assert_eq!([grip(0.0, 0.0), grip(399.0, 0.0), grip(0.0, 299.0), grip(399.0, 299.0)], [HitTest::Edge(-1, -1), HitTest::Edge(1, -1), HitTest::Edge(-1, 1), HitTest::Edge(1, 1)]);
        assert_eq!([grip(15.9, 2.0), grip(16.0, 2.0), grip(2.0, 15.9), grip(2.0, 16.0)], [HitTest::Edge(-1, -1), HitTest::Edge(0, -1), HitTest::Edge(-1, -1), HitTest::Edge(-1, 0)]);
        assert_eq!([grip(384.0, 297.0), grip(383.9, 297.0), grip(397.0, 284.0), grip(397.0, 283.9)], [HitTest::Edge(1, 1), HitTest::Edge(0, 1), HitTest::Edge(1, 1), HitTest::Edge(1, 0)]);
        // The pointer shows each direction.
        let shape = |across, down| HitTest::Edge(across, down).cursor();
        assert_eq!([shape(-1, 0), shape(1, 0), shape(0, -1), shape(0, 1)], [Some(Cursor::ResizeX), Some(Cursor::ResizeX), Some(Cursor::ResizeY), Some(Cursor::ResizeY)]);
        assert_eq!([shape(-1, -1), shape(1, 1), shape(1, -1), shape(-1, 1)], [Some(Cursor::ResizeDown), Some(Cursor::ResizeDown), Some(Cursor::ResizeUp), Some(Cursor::ResizeUp)]);
        assert_eq!([HitTest::TitleBar.cursor(), HitTest::Client.cursor()], [None, None]);
        // A window not resized by its own edges has none: a framed one, and a maximized bare
        // one.
        assert_eq!([ui.hit_test(pt(0.0, 150.0), false), ui.hit_test(pt(399.0, 299.0), false), ui.hit_test(pt(200.0, 2.0), false)], [HitTest::Client, HitTest::Client, HitTest::TitleBar]);
    }

    #[test]
    fn what_an_app_asks_of_its_window_is_taken_once_and_how_the_window_stands_is_heard() {
        let mut ui = window(&mut App::default());
        // Nothing is asked until the app asks.
        assert_eq!((ui.take_minimize(), ui.take_maximized(), ui.take_full_screen()), (false, None, None));
        ui.minimize();
        ui.set_maximized(true);
        ui.set_full_screen(true);
        assert_eq!((ui.take_minimize(), ui.take_maximized(), ui.take_full_screen()), (true, Some(true), Some(true)));
        assert_eq!((ui.take_minimize(), ui.take_maximized(), ui.take_full_screen()), (false, None, None));
        ui.set_maximized(false);
        ui.set_full_screen(false);
        assert_eq!((ui.take_maximized(), ui.take_full_screen()), (Some(false), Some(false)));
        // Maximized follows its placement; full screen is what the host says, and only a change
        // is news.
        assert!(!ui.maximized() && !ui.full_screen());
        let there = WindowPlacement { position: (10, 20), width: 400.0, height: 300.0, maximized: true };
        assert!(ui.set_window_placement(there) && ui.maximized());
        assert_eq!((ui.full_screen_now(true), ui.full_screen_now(true), ui.full_screen()), (true, false, true));
        // Full screen grips nowhere: no edge, no title bar.
        assert_eq!([ui.hit_test(pt(0.0, 0.0), true), ui.hit_test(pt(200.0, 15.0), true)], [HitTest::Client; 2]);
        assert_eq!((ui.full_screen_now(false), ui.full_screen(), ui.window_placement()), (true, false, Some(there)));
        assert_eq!(ui.hit_test(pt(200.0, 15.0), false), HitTest::TitleBar);

        // Maximize button reports HitTest::MaximizeButton (for Windows 11 Snap Layouts).
        let mut max_rect = Rect::EMPTY;
        let mut max_ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        max_ui.resize(Size { w: 400.0, h: 300.0 }, 1.0);
        for _ in 0..2 {
            max_ui.run(&mut |ui| {
                let bar = ui.row().h(Length::Px(30.0)).sense().open();
                ui.spacer();
                let max_btn = ui.button("Max");
                max_rect = max_btn.rect;
                ui.close();
                ui.set_title_bar(&bar);
                ui.set_maximize_button(&max_btn);
            });
        }
        let on_max = pt(max_rect.x + max_rect.w / 2.0, max_rect.y + max_rect.h / 2.0);
        assert_eq!(max_ui.hit_test(on_max, false), HitTest::MaximizeButton);
        assert_eq!(HitTest::MaximizeButton.cursor(), None);
    }

    #[test]
    fn window_control_glyphs_match_svg_masks_pixel_for_pixel() {
        for icon in [MINIMIZE, FILL, BACK, CLOSE] {
            assert_eq!(lines(icon), Path::svg(icon.path), "{}", icon.path);
            for px in 8..=64 {
                assert_eq!(drawn(icon, px).cover, crate::paint::draw_mask(icon, px).cover, "{} at {px} px", icon.path);
            }
        }
    }

    #[test]
    fn title_bar_hit_tests_controls_and_custom_widgets_cleanly() {
        let mut search = String::new();
        let (mut menu_r, mut search_r, mut bar_resp) = (Rect::EMPTY, Rect::EMPTY, TitleBarResponse::default());
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 600.0, h: 300.0 }, 1.0);
        for _ in 0..2 {
            ui.run(&mut |ui| {
                let line = ui.theme.line;
                ui.column().grow().open();
                bar_resp = ui.title_bar().height(36.0).border_bottom(line).show(|ui| {
                    menu_r = ui.button("File").rect;
                    ui.label("Taut Studio");
                    ui.spacer();
                    ui.row().w(Length::Px(160.0)).open();
                    search_r = ui.text_box(&mut search, "Search").rect;
                    ui.close();
                    ui.spacer();
                });
                ui.close();
            });
        }
        let mid = |r: Rect| pt(r.x + r.w / 2.0, r.y + r.h / 2.0);
        // Empty spacer area & non-interactive title text drag the window.
        assert_eq!(ui.hit_test(pt(menu_r.right() + 20.0, 18.0), false), HitTest::TitleBar);
        assert_eq!(ui.hit_test(pt(search_r.right() + 12.0, 18.0), false), HitTest::TitleBar);
        // Custom interactive widgets inside the title bar stay Client.
        assert_eq!(ui.hit_test(mid(menu_r), false), HitTest::Client);
        assert_eq!(ui.hit_test(mid(search_r), false), HitTest::Client);
        // Window controls: Minimize & Close -> Client; Maximize -> MaximizeButton (Snap Layouts).
        assert_eq!(ui.hit_test(mid(bar_resp.controls.minimize.rect), false), HitTest::Client);
        assert_eq!(ui.hit_test(mid(bar_resp.controls.maximize.rect), false), HitTest::MaximizeButton);
        assert_eq!(ui.hit_test(mid(bar_resp.controls.close.rect), false), HitTest::Client);
    }

    #[test]
    fn window_controls_actions_and_close_interception() {
        use crate::event::{Button, Event, Mods};

        let run_bar = |ui: &mut Ui, intercept: bool| -> TitleBarResponse {
            let mut out = TitleBarResponse::default();
            ui.run(&mut |ui| {
                out = ui.title_bar().intercept_close(intercept).show(|ui| {
                    ui.label("App");
                });
            });
            out
        };
        let click_rect = |ui: &mut Ui, r: Rect, intercept: bool| -> TitleBarResponse {
            let p = pt(r.x + r.w / 2.0, r.y + r.h / 2.0);
            let mut last = TitleBarResponse::default();
            for ev in [Event::Move(p), Event::Press(Button::Left, Mods::NONE), Event::Release(Button::Left)] {
                ui.event(ev);
                last = run_bar(ui, intercept);
            }
            last
        };

        // 1. Default actions: minimize, maximize, restore, and quit.
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 480.0, h: 240.0 }, 1.0);
        let _ = run_bar(&mut ui, false);
        let resp = run_bar(&mut ui, false);

        click_rect(&mut ui, resp.controls.minimize.rect, false);
        assert!(ui.take_minimize(), "clicking Minimize should request minimize");

        click_rect(&mut ui, resp.controls.maximize.rect, false);
        assert_eq!(ui.take_maximized(), Some(true), "clicking Maximize when unmaximized should maximize");

        // Now mark window maximized and click again -> should request restore.
        ui.set_window_placement(WindowPlacement { position: (0, 0), width: 480.0, height: 240.0, maximized: true });
        let resp = run_bar(&mut ui, false);
        click_rect(&mut ui, resp.controls.maximize.rect, false);
        assert_eq!(ui.take_maximized(), Some(false), "clicking Restore when maximized should restore");

        assert!(!ui.quitting());
        click_rect(&mut ui, resp.controls.close.rect, false);
        assert!(ui.quitting(), "clicking Close by default should quit");

        // 2. Intercepted close: reports close.clicked without calling quit().
        let mut ui2 = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui2.resize(Size { w: 480.0, h: 240.0 }, 1.0);
        let _ = run_bar(&mut ui2, true);
        let close_r = run_bar(&mut ui2, true).controls.close.rect;
        let mut intercepted = false;
        let p = pt(close_r.x + close_r.w / 2.0, close_r.y + close_r.h / 2.0);
        for ev in [Event::Move(p), Event::Press(Button::Left, Mods::NONE), Event::Release(Button::Left)] {
            ui2.event(ev);
            ui2.run(&mut |ui| {
                let r = ui.title_bar().intercept_close(true).show(|ui| {
                    ui.label("Unsaved");
                });
                intercepted |= r.controls.close.clicked;
            });
        }
        assert!(intercepted && !ui2.quitting(), "intercept_close(true) must report click without quitting");
    }

    #[test]
    fn window_controls_render_with_default_ui_and_swap_maximize_glyph() {
        use crate::surface::Surface;

        let render_pair = |maximized: bool| -> (Vec<u32>, usize, TitleBarResponse) {
            let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
            ui.resize(Size { w: 320.0, h: 60.0 }, 1.0);
            if maximized {
                ui.set_window_placement(WindowPlacement { position: (0, 0), width: 320.0, height: 60.0, maximized: true });
            }
            let mut resp = TitleBarResponse::default();
            for _ in 0..2 {
                ui.run(&mut |ui| {
                    resp = ui.title_bar().show(|ui| {
                        ui.label("Demo");
                    });
                });
            }
            // Must use the lightweight hand-built icon drawer, not require SVG setup.
            assert!(ui.shows.icon.is_some_and(|f| std::ptr::fn_addr_eq(f, drawn as fn(Icon, usize) -> Mask)));
            let surf = Surface::draw(&mut ui, 256);
            (surf.pixels, surf.width, resp)
        };

        let slice_of = |px: &[u32], w: usize, r: Rect| -> Vec<u32> {
            let (x0, y0, x1, y1) = (r.x as usize, r.y as usize, r.right() as usize, r.bottom() as usize);
            (y0..y1).flat_map(|y| px[y * w + x0..y * w + x1].iter().copied()).collect()
        };

        let (px_norm, w, resp_norm) = render_pair(false);
        let (px_max, _, resp_max) = render_pair(true);
        let panel = crate::Theme::dark().panel.0;

        let min_px = slice_of(&px_norm, w, resp_norm.controls.minimize.rect);
        let max_px = slice_of(&px_norm, w, resp_norm.controls.maximize.rect);
        let rst_px = slice_of(&px_max, w, resp_max.controls.maximize.rect);
        let cls_px = slice_of(&px_norm, w, resp_norm.controls.close.rect);

        assert!(min_px.iter().any(|&p| p != panel), "Minimize glyph did not draw");
        assert!(max_px.iter().any(|&p| p != panel), "Maximize glyph did not draw");
        assert!(cls_px.iter().any(|&p| p != panel), "Close glyph did not draw");
        assert_ne!(min_px, max_px, "Minimize and Maximize glyphs should differ");
        assert_ne!(max_px, cls_px, "Maximize and Close glyphs should differ");
        assert_ne!(max_px, rst_px, "Maximize and Restore glyphs should differ when maximized() toggles");
    }

    #[test]
    fn title_bar_clips_overflowing_content_so_window_controls_never_overlap() {
        let mut resp = TitleBarResponse::default();
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 260.0, h: 120.0 }, 1.0);
        for _ in 0..2 {
            ui.run(&mut |ui| {
                resp = ui.title_bar().show(|ui| {
                    for label in ["File", "Edit", "View", "Go", "Run", "Git", "Help"] {
                        let _ = ui.button(label);
                    }
                });
            });
        }
        // All 3 window controls stay flush on the right 132 px (260 - 3*44 = 128..260).
        assert_eq!(resp.controls.minimize.rect.x, 128.0);
        assert_eq!(resp.controls.maximize.rect.x, 172.0);
        assert_eq!(resp.controls.close.rect.x, 216.0);
        assert_eq!(resp.controls.close.rect.right(), 260.0);
        let mid = |r: Rect| pt(r.x + r.w / 2.0, r.y + r.h / 2.0);
        assert_eq!(ui.hit_test(mid(resp.controls.minimize.rect), false), HitTest::Client);
        assert_eq!(ui.hit_test(mid(resp.controls.maximize.rect), false), HitTest::MaximizeButton);
        assert_eq!(ui.hit_test(mid(resp.controls.close.rect), false), HitTest::Client);
    }
}
