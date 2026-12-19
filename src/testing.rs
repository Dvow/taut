//! A headless window for an app's own tests. The interface is clicked, typed into, dragged,
//! scrolled and left to wait, as a user would; elements are found as a screen reader finds
//! them, by role and name; and the rendering is compared with a saved picture.
//!
//! ```
//! use taut::testing::Trial;
//! use taut::{Role, Ui};
//!
//! #[derive(Default)]
//! struct App {
//!     presses: u32,
//!     name: String,
//! }
//!
//! fn describe(app: &mut App, ui: &mut Ui) {
//!     ui.label(&format!("{} presses", app.presses));
//!     app.presses += ui.button("Press").clicked as u32;
//!     ui.text_box(&mut app.name, "Your name");
//! }
//!
//! let mut trial = Trial::new(App::default(), describe);
//! trial.press(Role::Button, "Press");
//! trial.fill("Your name", "Ada");
//! assert_eq!((trial.app.presses, trial.app.name.as_str()), (1, "Ada"));
//! assert!(trial.has(Role::Text, "1 presses"));
//! // trial.looks_like("tests/looks/counter.png"); // saved the first time, held against after
//! ```
//!
//! It behaves as a window does. Each step takes a little time, as a hand does; the interface
//! runs when an event requires it and when it asked to be woken; and after each run only the
//! changed part of the image is redrawn. That image is then compared with a full fresh draw: a
//! step leaving anything stale fails right there, saying where, with both images saved to
//! inspect.
//!
//! Text uses the built-in font (each glyph 12 units wide and 20 high, in the theme's font), so
//! images are identical on every system: one saved on Windows holds on Linux. A test wanting
//! system text says so (`trial.ui.set_text_system(..)`), and its images are then that system's
//! only.
//!
//! A trial listens as a screen reader does, which is how it finds elements: so what a part does
//! only for a listening reader ([`select_for_reader`](Ui::select_for_reader)) it does in a
//! trial too, not in an unread window.
//!
//! None of this is in a program that does not use it.
use crate::accessibility::{AccessNode, Role};
use crate::event::{Button, Event, Mods, parse_keys};
use crate::geom::{Point, Rect, Size, pt, rect};
use crate::id::Id;
use crate::platform::LocalClipboard;
use crate::surface::Surface;
use crate::text::BuiltInFont;
use crate::ui::Ui;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// How long one hand step takes: a key, a press, a pointer move.
const STEP: Duration = Duration::from_millis(16);
/// Two presses at one spot closer together than this are a double click. (The library's own
/// threshold.)
const DOUBLE_CLICK: Duration = Duration::from_millis(500);
/// How many pointer moves a drag consists of, start to end.
const DRAG_MOVES: usize = 8;
/// The app's describe function, or a closure holding what it needs.
type Describes<A> = Box<dyn FnMut(&mut A, &mut Ui)>;
/// Tells the app the time before each run.
type Tells<A> = Box<dyn FnMut(&mut A, Duration)>;
/// How many trial failures in this process saved images: each failure's images get their own
/// number.
static FAILED: AtomicUsize = AtomicUsize::new(0);

/// A tracked secondary window inside a [`Trial`].
struct SecondTrial {
    id: Id,
    title: String,
    screen: Surface,
    pointer: Point,
    pressed: Option<(Duration, Point)>,
}

/// An app in a headless window: its state, its interface, and the window's image. Steps are
/// taken through its methods; the app state is read between them.
pub struct Trial<A> {
    /// The app's state, as its window would hold it: read or change it between steps.
    pub app: A,
    /// The interface, as a window keeps it.
    pub ui: Ui,
    /// The window's current image: redrawn only where something changed.
    pub screen: Surface,
    /// How many times the app was described in the last run: usually once, more where the
    /// description changed what it should have described.
    pub passes: usize,
    describe: Describes<A>,
    clock: Option<Tells<A>>,
    now: Duration,
    pointer: Point,
    /// When and where the left button last went down.
    pressed: Option<(Duration, Point)>,
    /// Open secondary windows tracked alongside the main window.
    windows: Vec<SecondTrial>,
}

impl<A> std::fmt::Debug for Trial<A> {
    /// Its interface, image and clock; not the app (which need not implement `Debug`).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Trial").field("ui", &self.ui).field("screen", &self.screen).field("passes", &self.passes).field("now", &self.now).field("windows", &self.windows.len()).finish_non_exhaustive()
    }
}

impl<A> Trial<A> {
    /// The app with this state, described by `describe` (its describe function, or a closure
    /// holding what it needs), in a window 640×480 units at scale 1, untouched. It has run
    /// once.
    pub fn new(app: A, describe: impl FnMut(&mut A, &mut Ui) + 'static) -> Self {
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.set_screen_reader(true);
        ui.resize(Size { w: 640.0, h: 480.0 }, 1.0);
        let screen = Surface::draw(&mut ui, 64);
        let mut trial = Trial { app, ui, screen, passes: 0, describe: Box::new(describe), clock: None, now: Duration::ZERO, pointer: pt(-1.0, -1.0), pressed: None, windows: Vec::new() };
        trial.run();
        trial
    }

    /// Tells the app the time before every run, as its `main` does from a clock: for an app
    /// acting on elapsed time (new numbers every second). The time is the trial's, which
    /// advances only by steps and `wait`.
    pub fn set_time(&mut self, to: impl FnMut(&mut A, Duration) + 'static) {
        self.clock = Some(Box::new(to));
        self.run();
    }

    /// Resizes the window to this many units at this many pixels per unit (a 150% screen is
    /// 1.5), and runs.
    pub fn resize(&mut self, width: f32, height: f32, scale: f32) {
        self.ui.resize(Size { w: width, h: height }, scale);
        self.run();
    }

    /// Titles of the currently open secondary windows, in description order.
    pub fn windows(&self) -> Vec<&str> {
        self.windows.iter().map(|sec| sec.title.as_str()).collect()
    }
    /// Whether a secondary window with this title is currently open.
    pub fn has_window(&self, title: &str) -> bool {
        self.windows.iter().any(|sec| sec.title == title)
    }
    /// Returns a handle for inspecting and driving the open secondary window with this title.
    /// Panics, listing currently open secondary windows, if none matches.
    pub fn window(&mut self, title: &str) -> WindowTrial<'_, A> {
        let Some(sec) = self.windows.iter().find(|sec| sec.title == title) else {
            panic!("no open window called {title:?}; open windows: {:?}", self.windows());
        };
        let (id, title) = (sec.id, sec.title.clone());
        WindowTrial { trial: self, id, title }
    }
    /// Whether the main window is currently blocked from user input by an open modal dialog
    /// window ([`SecondWindow::dialog`](crate::SecondWindow::dialog)).
    pub fn is_blocked(&self) -> bool {
        self.ui.window_blocked(0)
    }
    /// Requests that the main window close (as if its close button was clicked) and runs.
    pub fn request_close(&mut self) {
        self.ui.request_close();
        self.run();
    }

    /// Runs the app's description, redraws what changed, and compares the image with a full
    /// fresh draw. Returns what changed. (Every step does this when a window would; call it
    /// after changing `app` directly.)
    pub fn run(&mut self) -> Rect {
        if let Some(clock) = &mut self.clock {
            clock(&mut self.app, self.now);
        }
        let (app, describe, passes) = (&mut self.app, &mut self.describe, &mut self.passes);
        *passes = 0;
        let changed = self.ui.run(&mut |ui| {
            *passes += 1;
            describe(app, ui);
        });
        self.screen.redraw(&mut self.ui, changed);
        let afresh = Surface::draw(&mut self.ui, 64);
        if afresh.pixels != self.screen.pixels {
            let [left, top, right, bottom] = differs(self.screen.width, &self.screen.pixels, &afresh.pixels);
            let what = format!("drawing only what changed ({changed:?}) left the window different from drawing all of it, in pixels {left}..{right} across and {top}..{bottom} down");
            fail_surface(&self.screen, &what, ["stale-shown", "stale-afresh"], &afresh);
        }
        self.sync_windows();
        // Run once more with nothing new: it must change nothing. Where it does, the app
        // changed its state after being described, and a window would show the stale image
        // until something else happened.
        let (app, describe) = (&mut self.app, &mut self.describe);
        let again = self.ui.run(&mut |ui| describe(app, ui));
        if !again.is_empty() {
            let what = format!(
                "the window changed in {again:?} when it was run again with nothing new: what the app keeps was changed after the part that shows it was described, so a window would show it as it was until something else happens. Say `ui.rerun()` where it changes. (The app was described {} times in that run; a run describes it eight times at most.)",
                self.passes
            );
            let after = Surface::draw(&mut self.ui, 64);
            fail_surface(&self.screen, &what, ["unsettled-shown", "unsettled-after"], &after);
        }
        self.check_windows_settled();
        changed
    }

    /// Synchronizes tracked secondary window surfaces with live secondary windows, checking
    /// partial-vs-full redraw parity on every already-open secondary window.
    fn sync_windows(&mut self) {
        let live: Vec<(Id, String)> = self.ui.windows().map(|(id, title, _)| (id, title.to_string())).collect();
        self.windows.retain(|sec| live.iter().any(|(id, _)| *id == sec.id));
        for (id, title) in live {
            self.sync_one_window(id, title);
        }
    }

    fn sync_one_window(&mut self, id: Id, title: String) {
        let Trial { ui, windows, .. } = self;
        if let Some(sec) = windows.iter_mut().find(|w| w.id == id) {
            sec.title = title;
            let (w_changed, afresh) = ui.in_window(id, |ui| redraw_and_fresh(&mut sec.screen, ui)).expect("live second window exists");
            if afresh.pixels != sec.screen.pixels {
                let [left, top, right, bottom] = differs(sec.screen.width, &sec.screen.pixels, &afresh.pixels);
                let what = format!("drawing only what changed ({w_changed:?}) left window {:?} different from drawing all of it, in pixels {left}..{right} across and {top}..{bottom} down", sec.title);
                fail_surface(&sec.screen, &what, ["stale-shown", "stale-afresh"], &afresh);
            }
            return;
        }
        let screen = ui.in_window(id, draw_initial).expect("live second window exists");
        windows.push(SecondTrial { id, title, screen, pointer: pt(-1.0, -1.0), pressed: None });
    }

    /// Verifies no secondary window changed during the no-op stability pass.
    fn check_windows_settled(&mut self) {
        let Trial { ui, windows, passes, .. } = self;
        for sec in windows.iter() {
            let Some(w_again) = ui.in_window(sec.id, Ui::changed).filter(|r| !r.is_empty()) else { continue };
            let what = format!(
                "window {:?} changed in {w_again:?} when it was run again with nothing new: what the app keeps was changed after the part that shows it was described, so a window would show it as it was until something else happens. Say `ui.rerun()` where it changes. (The app was described {} times in that run; a run describes it eight times at most.)",
                sec.title, *passes
            );
            let after = ui.in_window(sec.id, |ui| Surface::draw(ui, 64)).expect("live second window exists");
            fail_surface(&sec.screen, &what, ["unsettled-shown", "unsettled-after"], &after);
        }
    }

    /// Lets so much time pass with nothing done: the interface runs whenever it asked to be
    /// woken meanwhile, as a window runs it. For a tooltip to appear, an animation to settle, a
    /// notice to expire, an animated picture to advance.
    pub fn wait(&mut self, time: Duration) {
        let end = self.now + time;
        // (A request to wake immediately counts as one millisecond later: an app asking for
        // that every run still reaches the end of the wait.)
        while let Some(due) = self.ui.wake_in().map(|wait| self.now + wait.max(Duration::from_millis(1))).filter(|due| *due <= end) {
            self.now = due;
            self.ui.set_time(due);
            self.run();
        }
        self.now = end;
        self.ui.set_time(end);
    }

    /// An event the window receives, one hand step after the last: the interface runs if it
    /// says anything changed. (The other methods are built from these.)
    pub fn event(&mut self, event: Event) {
        self.event_in(None, event);
    }

    /// Delivers `event` to the main window (`None`) or secondary window `Some(id)`, dropping user
    /// input cleanly while that window is blocked by a modal dialog.
    fn event_in(&mut self, target: Option<Id>, event: Event) {
        self.wait(STEP);
        if is_user_input(&event) && self.ui.window_blocked(target.unwrap_or(0)) {
            return;
        }
        let changed = match target {
            None => self.ui.event(event),
            Some(id) => self.ui.in_window(id, |ui| ui.event(event)).unwrap_or(false),
        };
        if changed {
            self.run();
        }
    }

    fn pointer_of(&self, target: Option<Id>) -> Point {
        match target {
            None => self.pointer,
            Some(id) => self.windows.iter().find(|w| w.id == id).map_or(pt(-1.0, -1.0), |w| w.pointer),
        }
    }
    fn set_pointer(&mut self, target: Option<Id>, at: Point) {
        let Some(id) = target else {
            self.pointer = at;
            return;
        };
        if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
            w.pointer = at;
        }
    }
    fn pressed_of(&self, target: Option<Id>) -> Option<(Duration, Point)> {
        match target {
            None => self.pressed,
            Some(id) => self.windows.iter().find(|w| w.id == id).and_then(|w| w.pressed),
        }
    }
    fn set_pressed(&mut self, target: Option<Id>, value: Option<(Duration, Point)>) {
        let Some(id) = target else {
            self.pressed = value;
            return;
        };
        if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
            w.pressed = value;
        }
    }

    fn move_to_in(&mut self, target: Option<Id>, at: Point) {
        self.set_pointer(target, at);
        self.event_in(target, Event::Move(at));
    }
    fn click_with_in(&mut self, target: Option<Id>, at: Point, button: Button, mods: Mods) {
        // (The press is two steps from now: after the move to `at`.)
        let press = self.now + STEP * 2;
        let soon = self.pressed_of(target).filter(|(when, last)| press < *when + DOUBLE_CLICK && (at.x - last.x).abs() < 4.0 && (at.y - last.y).abs() < 4.0);
        if let Some((when, _)) = soon.filter(|_| button == Button::Left) {
            self.wait(when + DOUBLE_CLICK - press);
        }
        self.move_to_in(target, at);
        self.press_and_let_go_in(target, button, mods);
    }
    fn double_click_in(&mut self, target: Option<Id>, at: Point) {
        self.click_with_in(target, at, Button::Left, Mods::NONE);
        self.press_and_let_go_in(target, Button::Left, Mods::NONE);
    }
    fn press_and_let_go_in(&mut self, target: Option<Id>, button: Button, mods: Mods) {
        let next = (button == Button::Left).then_some((self.now + STEP, self.pointer_of(target))).or_else(|| self.pressed_of(target));
        self.set_pressed(target, next);
        self.event_in(target, Event::Press(button, mods));
        self.event_in(target, Event::Release(button));
    }
    fn drag_in(&mut self, target: Option<Id>, from: Point, to: Point) {
        self.move_to_in(target, from);
        self.set_pressed(target, Some((self.now + STEP, from)));
        self.event_in(target, Event::Press(Button::Left, Mods::NONE));
        for step in 1..=DRAG_MOVES {
            let along = step as f32 / DRAG_MOVES as f32;
            self.move_to_in(target, pt(from.x + (to.x - from.x) * along, from.y + (to.y - from.y) * along));
        }
        self.event_in(target, Event::Release(Button::Left));
    }
    fn wheel_in(&mut self, target: Option<Id>, at: Point, across: f32, down: f32) {
        self.move_to_in(target, at);
        self.event_in(target, Event::Wheel(across, down));
    }
    fn drop_files_in(&mut self, target: Option<Id>, at: Point, files: &[PathBuf]) {
        self.event_in(target, Event::FilesHovered(true));
        self.move_to_in(target, at);
        self.event_in(target, Event::FilesDropped(files.to_vec()));
    }
    fn key_in(&mut self, target: Option<Id>, written: &str) {
        let Some((key, mods)) = parse_keys(written) else { panic!("{written:?} names no key") };
        self.event_in(target, Event::Key(key, mods));
    }

    /// Moves the pointer to `at`, in units from the window's top-left.
    pub fn move_to(&mut self, at: Point) {
        self.move_to_in(None, at);
    }
    /// A left click at `at`.
    pub fn click(&mut self, at: Point) {
        self.click_with(at, Button::Left, Mods::NONE);
    }
    /// A right click at `at`: where a context menu opens.
    pub fn right_click(&mut self, at: Point) {
        self.click_with(at, Button::Right, Mods::NONE);
    }
    /// A click with any button, with these modifiers held (Control to add a row, Shift to
    /// select a range). Two consecutive clicks at one spot stay two clicks: the second waits
    /// until the first is too old for a double click.
    pub fn click_with(&mut self, at: Point, button: Button, mods: Mods) {
        self.click_with_in(None, at, button, mods);
    }
    /// A left double click at `at`, as fast as a hand does it.
    pub fn double_click(&mut self, at: Point) {
        self.double_click_in(None, at);
    }
    /// The left button goes down at `from`, the pointer moves to `to` in a few steps, and the
    /// button is released there.
    pub fn drag(&mut self, from: Point, to: Point) {
        self.drag_in(None, from, to);
    }
    /// Scrolls the wheel with the pointer at `at`: so many units across and down (a usual wheel
    /// notch is about 40 down).
    pub fn wheel(&mut self, at: Point, across: f32, down: f32) {
        self.wheel_in(None, at, across, down);
    }
    /// Files from another program are dragged over the window and dropped at `at`.
    pub fn drop_files(&mut self, at: Point, files: &[PathBuf]) {
        self.drop_files_in(None, at, files);
    }

    /// Types text at the keyboard focus.
    pub fn type_text(&mut self, text: &str) {
        self.event_in(None, Event::Text(text.into()));
    }
    /// Presses a key, as menus write it: "Enter", "Ctrl+S", "Shift+Tab", "F2", "Down". (A typed
    /// letter is text: [`type_text`](Self::type_text). Panics on text naming no key.)
    pub fn key(&mut self, written: &str) {
        self.key_in(None, written);
    }

    /// Everything visible in the window, as screen readers are told now: each element's role,
    /// name, value, state and rectangle. (Elements scrolled out of view are told too, as
    /// offscreen: `access_nodes` has those.)
    pub fn visible_access_nodes(&self) -> &[AccessNode] {
        self.ui.visible_access_nodes()
    }
    /// Everything screen readers are told now, visible or not: the elements of
    /// [`visible_access_nodes`](Self::visible_access_nodes) plus those scrolled out of view,
    /// each saying which ([`AccessNode::visible`]).
    pub fn access_nodes(&self) -> &[AccessNode] {
        self.ui.access_nodes()
    }
    /// The element of this role named `name` (by its text, or its part's name: a text box by
    /// its placeholder). Fails, listing everything there is, when none exists.
    pub fn find(&self, role: Role, name: &str) -> &AccessNode {
        find_in(&self.ui, "the window", role, name)
    }
    /// Whether an element of this role named `name` exists.
    pub fn has(&self, role: Role, name: &str) -> bool {
        has_in(&self.ui, role, name)
    }
    /// Everything in the window, a line each: what a test reports when it finds nothing.
    pub fn dump(&self) -> String {
        dump_in(&self.ui)
    }
    /// Where a click on the element of this role named `name` lands: the centre of its visible
    /// part, where nothing covers it (a corner notice, a panel); else the uncovered point
    /// nearest the centre. Fails when no part is visible, or all of its visible part is
    /// covered, saying by what.
    pub fn center_of(&self, role: Role, name: &str) -> Point {
        center_of_in(&self.ui, "the window", role, name)
    }
    /// Clicks the element of this role named `name`, at its visible centre, or as near as
    /// nothing covers (see `spot`).
    pub fn press(&mut self, role: Role, name: &str) {
        let at = self.center_of(role, name);
        self.click(at);
    }
    /// Clicks the text box named `name` (by placeholder), selects all of it, and types `text`
    /// over it.
    pub fn fill(&mut self, name: &str, text: &str) {
        self.press(Role::TextBox, name);
        self.key("Ctrl+A");
        self.type_text(text);
    }

    /// Saves the window's current image as a PNG file, for inspection.
    pub fn save_png(&self, file: impl AsRef<Path>) {
        save_png_surface(&self.screen, file.as_ref());
    }
    /// Compares the window's current image with the PNG at `file`, pixel for pixel. Where none
    /// exists yet, this one is saved there as the reference. Where they differ, this one is
    /// saved beside it (`name.differs.png`) and the test fails, reporting how many pixels
    /// differ and where. (To accept the new image, replace the old one with it.)
    pub fn looks_like(&self, file: impl AsRef<Path>) {
        looks_like_surface(&self.screen, "the window", file.as_ref());
    }
}

/// A handle for inspecting and driving an open secondary window inside a [`Trial`].
///
/// Obtained via [`Trial::window`]. Action methods return `&mut Self` for fluent chaining:
/// `trial.window("Settings").fill("Port", "8080").press(Role::Button, "OK");`.
pub struct WindowTrial<'a, A> {
    trial: &'a mut Trial<A>,
    id: Id,
    title: String,
}

impl<A> std::fmt::Debug for WindowTrial<'_, A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowTrial").field("id", &self.id).field("title", &self.title).field("open", &self.is_open()).finish_non_exhaustive()
    }
}

impl<A> WindowTrial<'_, A> {
    fn ui(&self) -> &Ui {
        self.trial.ui.window_ui(self.id).unwrap_or_else(|| panic!("window {:?} is no longer open", self.title))
    }
    fn sec(&self) -> &SecondTrial {
        self.trial.windows.iter().find(|sec| sec.id == self.id).unwrap_or_else(|| panic!("window {:?} is no longer open", self.title))
    }
    fn label(&self) -> String {
        format!("window {:?}", self.title)
    }

    /// This secondary window's title.
    pub fn title(&self) -> &str {
        &self.title
    }
    /// Whether this secondary window is still open.
    pub fn is_open(&self) -> bool {
        self.trial.ui.window_ui(self.id).is_some()
    }
    /// Whether this secondary window is blocked from user input by a modal dialog opened after it.
    pub fn is_blocked(&self) -> bool {
        self.trial.ui.window_blocked(self.id)
    }
    /// This secondary window's current client size in units.
    pub fn size(&self) -> Size {
        self.ui().size()
    }
    /// This secondary window's current rendered image.
    pub fn screen(&self) -> &Surface {
        &self.sec().screen
    }
    /// Visible accessibility nodes inside this secondary window.
    pub fn visible_access_nodes(&self) -> &[AccessNode] {
        self.ui().visible_access_nodes()
    }
    /// All accessibility nodes (visible and offscreen) inside this secondary window.
    pub fn access_nodes(&self) -> &[AccessNode] {
        self.ui().access_nodes()
    }
    /// Finds the visible element of `role` named `name` inside this secondary window.
    pub fn find(&self, role: Role, name: &str) -> &AccessNode {
        find_in(self.ui(), &self.label(), role, name)
    }
    /// Whether a visible element of `role` named `name` exists inside this secondary window.
    pub fn has(&self, role: Role, name: &str) -> bool {
        has_in(self.ui(), role, name)
    }
    /// Lists every visible element inside this secondary window, one line each.
    pub fn dump(&self) -> String {
        dump_in(self.ui())
    }
    /// Uncovered click target for the element of `role` named `name` inside this secondary window.
    pub fn center_of(&self, role: Role, name: &str) -> Point {
        center_of_in(self.ui(), &self.label(), role, name)
    }
    /// Saves this secondary window's current image as a PNG file.
    pub fn save_png(&self, file: impl AsRef<Path>) {
        save_png_surface(self.screen(), file.as_ref());
    }
    /// Compares this secondary window's current image against the PNG at `file`.
    pub fn looks_like(&self, file: impl AsRef<Path>) {
        looks_like_surface(self.screen(), &self.label(), file.as_ref());
    }

    /// Resizes this secondary window to `width` × `height` units at `scale`, and runs.
    pub fn resize(&mut self, width: f32, height: f32, scale: f32) -> &mut Self {
        self.trial.ui.in_window(self.id, |ui| ui.resize(Size { w: width, h: height }, scale));
        self.trial.run();
        self
    }
    /// Requests that this secondary window close (as if its close button was clicked) and runs.
    pub fn request_close(&mut self) -> &mut Self {
        self.trial.ui.in_window(self.id, Ui::request_close);
        self.trial.run();
        self
    }
    /// Advances trial time by `time`, running any scheduled wakeups.
    pub fn wait(&mut self, time: Duration) -> &mut Self {
        self.trial.wait(time);
        self
    }
    /// Delivers an input event to this secondary window.
    pub fn event(&mut self, event: Event) -> &mut Self {
        self.trial.event_in(Some(self.id), event);
        self
    }
    /// Moves the pointer to `at` inside this secondary window.
    pub fn move_to(&mut self, at: Point) -> &mut Self {
        self.trial.move_to_in(Some(self.id), at);
        self
    }
    /// Left-clicks at `at` inside this secondary window.
    pub fn click(&mut self, at: Point) -> &mut Self {
        self.trial.click_with_in(Some(self.id), at, Button::Left, Mods::NONE);
        self
    }
    /// Right-clicks at `at` inside this secondary window.
    pub fn right_click(&mut self, at: Point) -> &mut Self {
        self.trial.click_with_in(Some(self.id), at, Button::Right, Mods::NONE);
        self
    }
    /// Clicks at `at` with `button` and `mods` inside this secondary window.
    pub fn click_with(&mut self, at: Point, button: Button, mods: Mods) -> &mut Self {
        self.trial.click_with_in(Some(self.id), at, button, mods);
        self
    }
    /// Left double-clicks at `at` inside this secondary window.
    pub fn double_click(&mut self, at: Point) -> &mut Self {
        self.trial.double_click_in(Some(self.id), at);
        self
    }
    /// Drags the left button from `from` to `to` inside this secondary window.
    pub fn drag(&mut self, from: Point, to: Point) -> &mut Self {
        self.trial.drag_in(Some(self.id), from, to);
        self
    }
    /// Scrolls the mouse wheel at `at` inside this secondary window.
    pub fn wheel(&mut self, at: Point, across: f32, down: f32) -> &mut Self {
        self.trial.wheel_in(Some(self.id), at, across, down);
        self
    }
    /// Drops `files` at `at` inside this secondary window.
    pub fn drop_files(&mut self, at: Point, files: &[PathBuf]) -> &mut Self {
        self.trial.drop_files_in(Some(self.id), at, files);
        self
    }
    /// Types `text` into the focused widget of this secondary window.
    pub fn type_text(&mut self, text: &str) -> &mut Self {
        self.trial.event_in(Some(self.id), Event::Text(text.into()));
        self
    }
    /// Presses a key (such as `"Enter"`, `"Ctrl+S"`, `"Tab"`) inside this secondary window.
    pub fn key(&mut self, written: &str) -> &mut Self {
        self.trial.key_in(Some(self.id), written);
        self
    }
    /// Clicks the visible element of `role` named `name` inside this secondary window.
    pub fn press(&mut self, role: Role, name: &str) -> &mut Self {
        let at = self.center_of(role, name);
        self.click(at)
    }
    /// Clicks the text box named `name`, selects all of it, and types `text` over it.
    pub fn fill(&mut self, name: &str, text: &str) -> &mut Self {
        self.press(Role::TextBox, name).key("Ctrl+A").type_text(text)
    }
    /// Runs `work` directly on this secondary window's [`Ui`]. Panics if the window is closed.
    pub fn with_ui<R>(&mut self, work: impl FnOnce(&mut Ui) -> R) -> R {
        self.trial.ui.in_window(self.id, work).unwrap_or_else(|| panic!("window {:?} is no longer open", self.title))
    }
}

/// Whether `event` is user input blocked by a modal dialog (as opposed to window lifecycle news).
fn is_user_input(event: &Event) -> bool {
    !matches!(event, Event::Focused(_) | Event::Minimized(_) | Event::Leave)
}

fn draw_initial(ui: &mut Ui) -> Surface {
    let _ = ui.changed();
    let _ = ui.changes();
    Surface::draw(ui, 64)
}

fn redraw_and_fresh(screen: &mut Surface, ui: &mut Ui) -> (Rect, Surface) {
    let changed = ui.changed();
    screen.redraw(ui, changed);
    (changed, Surface::draw(ui, 64))
}

/// Fails, reporting `what` went wrong, with the shown and expected images saved for inspection.
fn fail_surface(shown_surface: &Surface, what: &str, names: [&str; 2], other: &Surface) -> ! {
    // (Named by process and their own number: two tests failing at once, in one process or
    // two, do not overwrite each other's images.)
    let (folder, number) = (std::env::temp_dir().join("taut-trial"), FAILED.fetch_add(1, Ordering::Relaxed));
    let [shown, should] = names.map(|name| folder.join(format!("{}-{number}-{name}.png", std::process::id())));
    let saved = std::fs::create_dir_all(&folder).and(std::fs::write(&shown, shown_surface.to_png())).and(std::fs::write(&should, other.to_png()));
    let pictures = saved.map_or_else(|why| format!("(the pictures could not be saved: {why})"), |_| format!("as shown: {}, as it should be: {}", shown.display(), should.display()));
    panic!("{what}; {pictures}");
}

fn find_in<'a>(ui: &'a Ui, label: &str, role: Role, name: &str) -> &'a AccessNode {
    &ui.visible_access_nodes()[place_of_in(ui, label, role, name)]
}

fn place_of_in(ui: &Ui, label: &str, role: Role, name: &str) -> usize {
    let found = ui.visible_access_nodes().iter().position(|node| node.role == role && node.name == name);
    found.unwrap_or_else(|| panic!("nothing in {label} is a {role:?} called {name:?}; what there is:\n{}", dump_in(ui)))
}

fn has_in(ui: &Ui, role: Role, name: &str) -> bool {
    ui.visible_access_nodes().iter().any(|node| node.role == role && node.name == name)
}

fn dump_in(ui: &Ui) -> String {
    let line = |node: &AccessNode| {
        let value = if node.value.is_empty() { String::new() } else { format!(" = {:?}", node.value) };
        let on = if node.mixed { " (mixed)" } else { node.on.map_or("", |on| if on { " (on)" } else { " (off)" }) };
        format!("  {:?} {:?}{value}{on}", node.role, node.name)
    };
    ui.visible_access_nodes().iter().map(line).collect::<Vec<_>>().join("\n")
}

fn center_of_in(ui: &Ui, label: &str, role: Role, name: &str) -> Point {
    let node = &ui.visible_access_nodes()[place_of_in(ui, label, role, name)];
    let seen = node.seen.intersect(rect(0.0, 0.0, ui.size().w, ui.size().h));
    if seen.is_empty() {
        panic!("the {role:?} called {name:?} is not in view: it lies at {:?}", node.rect);
    }
    // The candidate points, from the centre out: on a grid over its visible part, at most
    // 33×33, never closer than a unit apart.
    let middle = pt(seen.x + seen.w / 2.0, seen.y + seen.h / 2.0);
    if over_in(ui, node.at, middle).is_none() {
        return middle;
    }
    let steps = [seen.w, seen.h].map(|side| (side as usize).clamp(1, 32));
    let mut places: Vec<Point> =
        (0..=steps[0]).flat_map(|x| (0..=steps[1]).map(move |y| (x, y))).map(|(x, y)| pt(seen.x + seen.w * x as f32 / steps[0] as f32, seen.y + seen.h * y as f32 / steps[1] as f32)).collect();
    places.retain(|place| seen.contains(*place));
    let far = |place: &Point| (place.x - middle.x).powi(2) + (place.y - middle.y).powi(2);
    let free = places.iter().filter(|place| over_in(ui, node.at, **place).is_none()).min_by(|a, b| far(a).total_cmp(&far(b)));
    free.copied().unwrap_or_else(|| {
        panic!("the {role:?} called {name:?} is covered where it shows, in {seen:?}: {} lies over it", over_in(ui, node.at, middle).map_or(String::new(), |cover| named_in(ui, cover)))
    })
}

fn over_in(ui: &Ui, of: u32, at: Point) -> Option<Id> {
    let (tree, top) = (&ui.tree, ui.visible_boxes.hits.iter().rev().find(|(_, seen)| seen.contains(at))?.0);
    let mine = |box_at: usize| box_at >= of as usize && box_at < tree.specs[of as usize].end as usize || box_at < of as usize && tree.specs[box_at].end > of;
    let found = tree.specs.iter().position(|spec| spec.id == top);
    found.is_none_or(|box_at| !mine(box_at)).then_some(top)
}

fn named_in(ui: &Ui, id: Id) -> String {
    let (tree, nodes) = (&ui.tree, ui.access_nodes());
    let Some(at) = tree.specs.iter().position(|spec| spec.id == id) else {
        let bar = tree.specs.iter().find(|spec| [0, 1].iter().any(|axis| crate::paint::bar_id(spec.id, *axis) == id));
        return bar.map_or(format!("a box that takes the pointer (id {id:x})"), |spec| format!("the scroll bar of the box {:x}", spec.id));
    };
    let around = nodes.iter().rev().find(|thing| thing.at as usize <= at && tree.specs[thing.at as usize].end as usize > at);
    around.map_or(format!("a box that takes the pointer (id {id:x})"), |thing| format!("the {:?} called {:?}", thing.role, thing.name))
}

fn save_png_surface(surface: &Surface, file: &Path) {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder).unwrap_or_else(|why| panic!("{} could not be made: {why}", folder.display()));
    }
    std::fs::write(file, surface.to_png()).unwrap_or_else(|why| panic!("{} could not be written: {why}", file.display()));
}

fn looks_like_surface(surface: &Surface, label: &str, file: &Path) {
    let differing = file.with_extension("differs.png");
    let Some((width, saved)) = std::fs::read(file).ok().and_then(|bytes| crate::png::decode(&bytes)) else {
        return save_png_surface(surface, file);
    };
    let (_, now) = crate::png::decode(&surface.to_png()).expect("a picture of the library's own reads back");
    if (width, saved.len()) == (surface.width, now.len()) && saved == now {
        _ = std::fs::remove_file(&differing);
        return;
    }
    save_png_surface(surface, &differing);
    let size = |width: usize, pixels: &[u32]| format!("{width} by {}", pixels.len() / width.max(1));
    if width != surface.width || saved.len() != now.len() {
        panic!("{label} is {}, the picture in {} {}; this one is in {}", size(surface.width, &now), file.display(), size(width, &saved), differing.display());
    }
    let count = saved.iter().zip(&now).filter(|(a, b)| a != b).count();
    let [left, top, right, bottom] = differs(width, &saved, &now);
    panic!("{count} pixels differ from {}, in {left}..{right} across and {top}..{bottom} down; this picture is in {}", file.display(), differing.display());
}

/// The bounding box of every differing pixel of two images `width` wide: left, top, right,
/// bottom.
fn differs(width: usize, one: &[u32], other: &[u32]) -> [usize; 4] {
    let places = one.iter().zip(other).enumerate().filter(|(_, (a, b))| a != b).map(|(at, _)| (at % width.max(1), at / width.max(1)));
    places.fold([usize::MAX, usize::MAX, 0, 0], |[left, top, right, bottom], (x, y)| [left.min(x), top.min(y), right.max(x + 1), bottom.max(y + 1)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::pt;
    use crate::layout::Length;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    /// An app with something of every kind a test does.
    #[derive(Default)]
    struct Probe {
        presses: u32,
        doubles: u32,
        forgotten: bool,
        name: String,
        wide: f32,
        on: bool,
        slid: f32,
        rows: Vec<usize>,
        /// Changed after it is shown, on Enter, without requesting a rerun: the mistake a trial
        /// must catch.
        careless: bool,
        counted: u32,
    }

    fn probe(app: &mut Probe, ui: &mut Ui) {
        let t = ui.theme;
        ui.column().grow().pad(10.0).gap(8.0).open();
        ui.row().gap(8.0).open();
        let press = ui.button("Press");
        (app.presses, app.doubles) = (app.presses + press.clicked as u32, app.doubles + press.double_clicked as u32);
        ui.tooltip(&press, "Presses once");
        if ui.context_menu(&press) {
            app.forgotten |= ui.menu_item("Forget").clicked;
            ui.close();
        }
        ui.switch(&mut app.on, "Slide");
        app.slid = ui.animate(ui.id("slid"), if app.on { 200.0 } else { 0.0 }, Duration::from_millis(200));
        ui.label(&format!("counted {}", app.counted));
        ui.close();
        ui.text_box(&mut app.name, "Name");
        ui.row().h(Length::Px(20.0)).open();
        ui.el().w(Length::Px(app.wide.max(40.0))).fill(t.accent).show();
        ui.splitter(&mut app.wide, 40.0, 300.0);
        ui.close();
        app.rows = ui.list(1000, 20.0).collect();
        for row in app.rows.clone() {
            ui.label(&format!("row {row}"));
        }
        ui.close();
        ui.close();
        if ui.keys("Ctrl+K") {
            ui.notice("Kept");
        }
        // (A careless app changes what it showed in response to something that triggers no
        // rerun: here, the pointer being over the window.)
        if app.careless && ui.pointer().is_some() {
            app.counted += 1;
        }
    }

    #[test]
    fn things_are_found_by_what_a_screen_reader_is_told_and_pressed() {
        let mut trial = Trial::new(Probe::default(), probe);
        trial.press(Role::Button, "Press");
        trial.press(Role::Button, "Press");
        assert_eq!((trial.app.presses, trial.app.doubles), (2, 0), "two clicks in a row are two clicks");
        let at = trial.center_of(Role::Button, "Press");
        trial.double_click(at);
        assert_eq!((trial.app.presses, trial.app.doubles), (4, 1));
        trial.right_click(at);
        trial.press(Role::MenuItem, "Forget");
        assert!(trial.app.forgotten);
        trial.press(Role::Switch, "Slide");
        assert_eq!(trial.find(Role::Switch, "Slide").on, Some(true));
        // A missing element is reported, with everything that exists.
        let missing = catch_unwind(AssertUnwindSafe(|| trial.press(Role::Button, "Nothing"))).unwrap_err();
        let said = missing.downcast_ref::<String>().unwrap();
        assert!(said.contains("a Button called \"Nothing\"") && said.contains("  Switch \"Slide\" (on)"), "{said}");
    }

    #[test]
    fn time_passes_for_tool_tips_notices_and_glides() {
        let mut trial = Trial::new(Probe::default(), probe);
        let at = trial.center_of(Role::Button, "Press");
        trial.move_to(at);
        assert!(!trial.has(Role::Text, "Presses once"));
        trial.wait(Duration::from_millis(600));
        assert!(trial.has(Role::Text, "Presses once"), "the tool tip came once the pointer rested");

        trial.key("Ctrl+K");
        assert!(trial.has(Role::Text, "Kept"));
        trial.wait(Duration::from_secs(5));
        assert!(!trial.has(Role::Text, "Kept"), "and went by itself");

        trial.press(Role::Switch, "Slide");
        trial.wait(Duration::from_millis(60));
        assert!(trial.app.slid > 0.0 && trial.app.slid < 200.0, "on its way: {}", trial.app.slid);
        trial.wait(Duration::from_millis(300));
        assert_eq!(trial.app.slid, 200.0);
    }

    #[test]
    fn text_is_typed_keys_pressed_bars_dragged_and_lists_scrolled() {
        let mut trial = Trial::new(Probe { wide: 40.0, ..Default::default() }, probe);
        trial.fill("Name", "Ada");
        trial.key("Home");
        trial.type_text("X");
        assert_eq!(trial.app.name, "XAda");
        trial.fill("Name", "Grace");
        assert_eq!(trial.find(Role::TextBox, "Name").value, "Grace", "filled anew");

        let bar = 10.0 + 40.0 + 2.0;
        let y = trial.find(Role::TextBox, "Name").rect.bottom() + 8.0 + 10.0;
        trial.drag(pt(bar, y), pt(bar + 100.0, y));
        assert_eq!(trial.app.wide, 140.0);

        assert_eq!(trial.app.rows.first(), Some(&0));
        trial.wheel(pt(300.0, 300.0), 0.0, 200.0);
        assert_eq!(trial.app.rows.first(), Some(&10), "scrolled ten rows on");
        assert!(!trial.has(Role::Text, "row 0") && trial.has(Role::Text, "row 10"));
        // A long list tells only its visible rows: each gives its position among all, so a
        // screen reader knows the list's length.
        assert_eq!((trial.find(Role::Text, "row 10").position, trial.find(Role::Text, "row 12").position), (Some([11, 1000]), Some([13, 1000])));
    }

    #[test]
    fn the_window_is_any_size_at_any_scale() {
        let mut trial = Trial::new(Probe::default(), probe);
        assert_eq!((trial.screen.width, trial.screen.height), (640, 480));
        trial.resize(300.0, 200.0, 2.0);
        assert_eq!((trial.screen.width, trial.screen.height), (600, 400));
        trial.press(Role::Button, "Press");
        assert_eq!(trial.app.presses, 1, "places are in units, at any scale");
    }

    #[test]
    fn pictures_are_saved_then_held_against_and_what_differs_is_saved() {
        let folder = std::env::temp_dir().join(format!("taut-trial-pictures-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&folder);
        let (file, differing) = (folder.join("probe.png"), folder.join("probe.differs.png"));
        let mut trial = Trial::new(Probe::default(), probe);
        trial.looks_like(&file);
        assert!(file.is_file(), "saved the first time");
        trial.looks_like(&file);
        trial.press(Role::Switch, "Slide");
        trial.wait(Duration::from_secs(1));
        let failed = catch_unwind(AssertUnwindSafe(|| trial.looks_like(&file))).unwrap_err();
        let said = failed.downcast_ref::<String>().unwrap();
        assert!(said.contains("pixels differ") && differing.is_file(), "{said}");
        // Accepted as the reference, it holds; and the differing image is removed.
        std::fs::rename(&differing, &file).unwrap();
        trial.looks_like(&file);
        assert!(!differing.exists());
        trial.resize(320.0, 240.0, 1.0);
        let failed = catch_unwind(AssertUnwindSafe(|| trial.looks_like(&file))).unwrap_err();
        assert!(failed.downcast_ref::<String>().unwrap().contains("the window is 320 by 240"));
        _ = std::fs::remove_dir_all(&folder);
    }

    /// Three groups of eight rows in a 200-high scrolling list, each under a 30-high sticky
    /// heading; and a notice that can cover the list's right side.
    #[derive(Default)]
    struct Groups {
        pressed: Vec<String>,
        notice: bool,
        notice_over_all: bool,
    }
    fn groups(app: &mut Groups, ui: &mut Ui) {
        use crate::layout::{Align, Flow};
        let t = ui.theme;
        ui.el().flow(Flow::Stack).grow().open();
        ui.column().grow().pad(10.0).open();
        ui.column().w(Length::Px(300.0)).h(Length::Px(200.0)).scroll().open();
        for group in 1..=3 {
            ui.column().open();
            ui.row().h(Length::Px(30.0)).pad(4.0).fill(t.panel).sticky().open();
            ui.label(&format!("Group {group}"));
            ui.close();
            for row in 1..=8 {
                let name = format!("Row {group}.{row}");
                if ui.button(&name).clicked {
                    app.pressed.push(name);
                }
            }
            ui.close();
        }
        ui.close();
        ui.close();
        if app.notice {
            let (at, wide) = if app.notice_over_all { (0.0, 400.0) } else { (150.0, 200.0) };
            let notice = ui.column().place((Align::Start, Align::Start)).offset(at, 10.0).w(Length::Px(wide)).h(Length::Px(250.0)).fill(t.raised).sense().open();
            ui.tell(&notice, Role::Group, None, "Notice");
            ui.label("Saved");
            ui.close();
        }
        ui.close();
    }

    #[test]
    fn a_heading_that_sticks_stays_at_the_top_until_the_next_one_comes() {
        let mut trial = Trial::new(Groups::default(), groups);
        let top = |trial: &Trial<Groups>, name: &str| trial.access_nodes().iter().find(|said| said.name == name).map(|said| said.rect.y).unwrap();
        // (The first heading's text position, and the first row's, right under the heading at
        // the list's top.)
        let (label, first, row) = (top(&trial, "Group 1"), top(&trial, "Row 1.1"), top(&trial, "Row 1.2") - top(&trial, "Row 1.1"));
        assert_eq!(first, 10.0 + 30.0);
        // Scrolled a little: the first heading stays put over the rows passing under it, which
        // are hidden there (the first row entirely).
        trial.wheel(pt(100.0, 100.0), 0.0, 40.0);
        assert_eq!((top(&trial, "Group 1"), top(&trial, "Row 1.1")), (label, first - 40.0));
        assert!(!trial.has(Role::Button, "Row 1.1") && trial.access_nodes().iter().any(|said| said.name == "Row 1.1" && !said.visible));
        // A row half under the heading is pressed where it shows, below it.
        trial.press(Role::Button, "Row 1.2");
        assert_eq!(trial.app.pressed, ["Row 1.2"]);
        // Scrolled on until the second heading is 10 below the top: the first is pushed up with
        // the end of its group, 20 above where it stood. Then it is gone, and the second sticks
        // at the top in its place.
        let group = 30.0 + 8.0 * row;
        trial.wheel(pt(100.0, 100.0), 0.0, group - 40.0 - 10.0);
        assert_eq!((top(&trial, "Group 1"), top(&trial, "Group 2")), (label - 20.0, label + 10.0));
        trial.wheel(pt(100.0, 100.0), 0.0, 20.0);
        assert_eq!((top(&trial, "Group 2"), trial.has(Role::Text, "Group 1")), (label, false));
        // Focus moves up into a row under the heading: it scrolls out from under it.
        trial.press(Role::Button, "Row 2.3");
        trial.key("Up");
        trial.key("Up");
        let focused = trial.visible_access_nodes().iter().find(|said| said.focused).map(|said| (said.name.clone(), said.rect.y)).unwrap();
        assert_eq!(focused, ("Row 2.1".to_string(), first));
    }

    #[test]
    fn what_is_out_of_view_is_told_and_a_screen_reader_brings_it_into_view() {
        let mut trial = Trial::new(Groups::default(), groups);
        // All rows are told; those below the list's edge as not visible, and absent from what
        // shows.
        let told = |trial: &Trial<Groups>, name: &str| trial.access_nodes().iter().find(|said| said.name == name).map(|said| (said.visible, said.id)).unwrap();
        assert_eq!((told(&trial, "Row 1.1").0, told(&trial, "Row 3.8").0, trial.access_nodes().len() > trial.visible_access_nodes().len()), (true, false, true));
        assert!(!trial.has(Role::Button, "Row 3.8"));
        // At a screen reader's request, the list scrolls it into view.
        trial.ui.show_for_reader(told(&trial, "Row 3.8").1);
        trial.run();
        assert!(told(&trial, "Row 3.8").0 && trial.has(Role::Button, "Row 3.8") && !trial.has(Role::Button, "Row 1.1"));
    }

    #[test]
    fn a_press_goes_where_nothing_lies_over_the_thing() {
        let mut trial = Trial::new(Groups { notice: true, ..Default::default() }, groups);
        // The notice covers the rows' right half, including their centres: a row is pressed on
        // its left, where it shows.
        let row = trial.find(Role::Button, "Row 1.3").rect;
        assert!(row.x + row.w / 2.0 > 150.0 && trial.center_of(Role::Button, "Row 1.3").x < 150.0);
        trial.press(Role::Button, "Row 1.3");
        assert_eq!(trial.app.pressed, ["Row 1.3"]);
        // An element entirely covered cannot be pressed, and the test says what covers it.
        trial.app.notice_over_all = true;
        trial.run();
        let failed = catch_unwind(AssertUnwindSafe(|| trial.press(Role::Button, "Row 1.3"))).unwrap_err();
        let said = failed.downcast_ref::<String>().unwrap();
        assert!(said.contains("covered") && said.contains("the Group called \"Notice\""), "{said}");
    }

    #[test]
    #[should_panic(expected = "drawing only what changed")]
    fn a_picture_left_stale_fails_the_step() {
        let mut trial = Trial::new(Probe::default(), probe);
        trial.screen.pixels[641 * 5] ^= 0x00ff_ffff; // as if a step had missed this pixel
        trial.press(Role::Button, "Press");
    }

    #[test]
    #[should_panic(expected = "run again with nothing new")]
    fn a_change_after_the_part_that_shows_it_fails_the_step() {
        let mut trial = Trial::new(Probe { careless: true, ..Default::default() }, probe);
        trial.press(Role::Button, "Press");
    }

    #[test]
    #[should_panic(expected = "\"Ctrl+Hyper\" names no key")]
    fn words_that_name_no_key_fail() {
        Trial::new(Probe::default(), probe).key("Ctrl+Hyper");
    }

    #[test]
    fn time_is_told_to_an_app_that_asks() {
        fn clock(app: &mut Probe, now: Duration) {
            app.counted = now.as_millis() as u32;
        }
        let mut trial = Trial::new(Probe::default(), probe);
        trial.set_time(clock);
        trial.wait(Duration::from_secs(2));
        trial.run();
        assert!(trial.has(Role::Text, "counted 2000"), "{}", trial.dump());
    }

    struct MultiApp {
        main_clicks: u32,
        port: String,
        saved_port: String,
        main_close_seen: bool,
        settings: crate::second_window::SecondWindow,
        confirm: crate::second_window::SecondWindow,
    }

    impl Default for MultiApp {
        fn default() -> Self {
            Self {
                main_clicks: 0,
                port: "3000".into(),
                saved_port: String::new(),
                main_close_seen: false,
                settings: crate::second_window::SecondWindow::default(),
                confirm: crate::second_window::SecondWindow { open: false, ..crate::second_window::SecondWindow::new(280.0, 140.0).dialog() },
            }
        }
    }

    fn multi_app(app: &mut MultiApp, ui: &mut Ui) {
        if ui.close_requested() {
            app.main_close_seen = true;
            ui.cancel_close("keep open");
        }
        ui.column().pad(12.0).gap(8.0).open();
        ui.label(&format!("clicks {}", app.main_clicks));
        if ui.button("Main Action").clicked {
            app.main_clicks += 1;
        }
        if ui.button("Open Settings").clicked {
            app.settings.open = true;
        }
        if ui.button("Open Confirm").clicked {
            app.confirm.open = true;
        }
        ui.close();

        let (port, saved_port) = (&mut app.port, &mut app.saved_port);
        ui.window_with(&mut app.settings, "Settings", |ui| {
            ui.column().pad(12.0).gap(8.0).open();
            ui.text_box(port, "Port");
            if ui.button("OK").clicked {
                *saved_port = port.clone();
                ui.quit();
            }
            ui.close();
        });

        ui.window_with(&mut app.confirm, "Confirm", |ui| {
            ui.column().pad(12.0).gap(8.0).open();
            ui.label("Proceed?");
            if ui.button("Accept").clicked {
                ui.quit();
            }
            ui.close();
        });
    }

    #[test]
    fn secondary_windows_are_driven_verified_and_modal_blocked() {
        let mut trial = Trial::new(MultiApp::default(), multi_app);
        assert!(trial.windows().is_empty());
        assert!(!trial.has_window("Settings"));
        assert!(!trial.is_blocked());

        // Missing secondary window panics with open window list.
        let missing = catch_unwind(AssertUnwindSafe(|| {
            let _ = trial.window("Settings");
        }))
        .unwrap_err();
        assert!(missing.downcast_ref::<String>().unwrap().contains("no open window called \"Settings\""));

        // Open Settings via main window button and drive it fluently.
        trial.press(Role::Button, "Open Settings");
        assert_eq!(trial.windows(), vec!["Settings"]);
        assert!(trial.has_window("Settings"));
        {
            let mut win = trial.window("Settings");
            assert_eq!(win.title(), "Settings");
            assert!(win.is_open());
            assert!(!win.is_blocked());
            assert!(win.has(Role::TextBox, "Port"));
            assert!(!format!("{win:?}").is_empty());
            win.resize(360.0, 220.0, 1.0);
            assert_eq!(win.size(), Size { w: 360.0, h: 220.0 });
            let scale = win.with_ui(|ui| ui.scale());
            assert_eq!(scale, 1.0);
            win.fill("Port", "8080").press(Role::Button, "OK");
            assert!(!win.is_open());
        }
        assert_eq!(trial.app.saved_port, "8080");
        assert!(!trial.has_window("Settings"));

        // Reopen Settings and close via request_close().
        trial.press(Role::Button, "Open Settings");
        assert!(trial.has_window("Settings"));
        trial.window("Settings").request_close();
        assert!(!trial.has_window("Settings"));

        // Modal dialog blocks input to main window while allowing input to the dialog itself.
        trial.press(Role::Button, "Open Confirm");
        assert!(trial.is_blocked());
        assert!(!trial.window("Confirm").is_blocked());
        trial.press(Role::Button, "Main Action");
        assert_eq!(trial.app.main_clicks, 0, "modal dialog must block main window clicks");
        trial.window("Confirm").press(Role::Button, "Accept");
        assert!(!trial.has_window("Confirm"));
        assert!(!trial.is_blocked());
        trial.press(Role::Button, "Main Action");
        assert_eq!(trial.app.main_clicks, 1);

        // Main window request_close().
        trial.request_close();
        assert!(trial.app.main_close_seen);
    }

    #[test]
    #[should_panic(expected = "left window \"Settings\" different from drawing all of it")]
    fn stale_secondary_window_surface_fails_the_step() {
        let mut trial = Trial::new(MultiApp::default(), multi_app);
        trial.press(Role::Button, "Open Settings");
        trial.windows[0].screen.pixels[10] ^= 0x00ff_ffff;
        trial.window("Settings").fill("Port", "9090");
    }
}
