use gpui::{
    App, AppContext, Bounds, Context, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, TaskExt, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, px, rgb, size,
};
use gpui_platform::application;

struct Hello {
    presses: u32,
}

impl Render for Hello {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = SharedString::from(format!("Pressed {} times", self.presses));
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(0xffffff))
            .p(px(16.0))
            .gap(px(10.0))
            .child(div().text_color(rgb(0x111111)).child(label))
            .child(
                div()
                    .id("press-btn")
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(4.0))
                    .bg(rgb(0xe0e0e0))
                    .text_color(rgb(0x111111))
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.presses += 1;
                        cx.notify();
                    }))
                    .child("Press"),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(320.0), px(160.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Hello".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_window, cx| cx.new(|_cx| Hello { presses: 0 }),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
