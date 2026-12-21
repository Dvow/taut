//! Client-side window decorations, for Wayland compositors that leave them to the app (GNOME's,
//! and any without server-side decorations).
//!
//! A title bar over the window: the title, and minimize, maximize/restore and close buttons. It
//! is a `Ui` of its own in the app's theme. It moves the window, and its edges resize it. The
//! window's host shows it, feeds it pointer input, and carries out its buttons.
pub(crate) use crate::frameless::HIGH;
use crate::frameless::{BACK, BUTTON, CLOSE, FILL, MINIMIZE, control_button, drawn};
use crate::layout::{Align, Length};
use crate::platform::LocalClipboard;
use crate::text::TextSystem;
use crate::theme::Theme;
use crate::ui::Ui;

/// What a bar button asked of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    Minimize,
    /// Maximize, or restore.
    Fill,
    Close,
}

/// One window's title bar and its state: title, maximized, and focused (the title is fainter
/// when not).
pub(crate) struct TitleBar {
    pub(crate) ui: Ui,
    pub(crate) title: String,
    pub(crate) filling: bool,
    pub(crate) active: bool,
}

impl TitleBar {
    /// A bar that writes with `text`.
    pub(crate) fn new(text: Box<dyn TextSystem>) -> Self {
        let mut ui = Ui::new(text, Box::new(LocalClipboard::default()));
        ui.shows.icon = Some(drawn);
        TitleBar { ui, title: String::new(), filling: false, active: true }
    }

    /// Runs the bar in the window's theme; returns the button pressed, if any.
    pub(crate) fn run(&mut self, theme: Theme) -> Option<Asked> {
        let (title, filling, active, mut asked) = (self.title.as_str(), self.filling, self.active, None);
        self.ui.theme = theme;
        self.ui.run(&mut |ui: &mut Ui| asked = asked.or(describe(ui, title, filling, active)));
        asked
    }
}

/// The bar: title at the start, three buttons at the end, on the panel colour. Dragging it
/// moves the window.
fn describe(ui: &mut Ui, title: &str, filling: bool, active: bool) -> Option<Asked> {
    let t = ui.theme;
    let ink = if active { t.text } else { t.text_faint };
    let strip = ui.row().w(Length::Grow(1.0)).h(Length::Px(HIGH as f32)).align(Align::Start, Align::Center).fill(t.panel).sense().open();
    ui.el().text(title, t.font, ink).pad((12.0, 0.0)).shrink(1).show();
    ui.spacer();
    let buttons = [(MINIMIZE, "Minimize", Asked::Minimize), (if filling { BACK } else { FILL }, if filling { "Restore" } else { "Maximize" }, Asked::Fill), (CLOSE, "Close", Asked::Close)];
    let pressed = buttons.map(|(icon, label, asked)| control_button(ui, icon, label, [BUTTON, HIGH as f32], asked == Asked::Close, ink).clicked.then_some(asked));
    ui.close();
    ui.set_title_bar(&strip);
    pressed.into_iter().flatten().next()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Button, Event, Mods};
    use crate::frameless::HitTest;
    use crate::geom::{Size, pt};
    use crate::paint::Mask;
    use crate::text::BuiltInFont;
    use crate::ui::Icon;

    /// A bar 400 units wide, laid out once.
    fn title_bar() -> TitleBar {
        let mut bar = TitleBar::new(Box::new(BuiltInFont));
        bar.title = "Notes".into();
        bar.ui.resize(Size { w: 400.0, h: HIGH as f32 }, 1.0);
        bar.run(Theme::dark());
        bar.run(Theme::dark());
        bar
    }

    /// Clicks the bar at `x`; returns what that asked.
    fn click(bar: &mut TitleBar, x: f32) -> Option<Asked> {
        let mut asked = None;
        for event in [Event::Move(pt(x, 17.0)), Event::Press(Button::Left, Mods::NONE), Event::Release(Button::Left)] {
            bar.ui.event(event);
            asked = asked.or(bar.run(Theme::dark()));
        }
        asked
    }

    #[test]
    fn the_strip_is_taken_hold_of_where_its_buttons_are_not() {
        let bar = title_bar();
        assert_eq!(bar.ui.hit_test(pt(100.0, 17.0), false), HitTest::TitleBar, "beside the title: the window moves");
        assert_eq!(bar.ui.hit_test(pt(20.0, 17.0), false), HitTest::TitleBar, "on the title too");
        assert_eq!(bar.ui.hit_test(pt(400.0 - BUTTON / 2.0, 17.0), false), HitTest::Client, "a button is pressed as ever");
        assert_eq!(bar.ui.hit_test(pt(200.0, 2.0), true), HitTest::Edge(0, -1), "its top edge sizes the window");
    }

    #[test]
    fn the_bar_uses_the_hand_built_icon_drawer() {
        assert!(title_bar().ui.shows.icon.is_some_and(|draws| std::ptr::fn_addr_eq(draws, drawn as fn(Icon, usize) -> Mask)));
    }

    #[test]
    fn each_button_asks_for_its_own() {
        let mut bar = title_bar();
        let middle = |nth: f32| 400.0 - BUTTON * (3.0 - nth) + BUTTON / 2.0;
        assert_eq!(click(&mut bar, middle(0.0)), Some(Asked::Minimize));
        assert_eq!(click(&mut bar, middle(1.0)), Some(Asked::Fill));
        assert_eq!(click(&mut bar, middle(2.0)), Some(Asked::Close));
        assert_eq!(click(&mut bar, 100.0), None, "the bar itself is no button");
    }
}
