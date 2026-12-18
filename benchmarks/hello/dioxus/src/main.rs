use dioxus::desktop::{Config, LogicalSize, WindowBuilder};
use dioxus::prelude::*;

fn main() {
    let cfg = Config::new().with_window(
        WindowBuilder::new()
            .with_title("Hello")
            .with_inner_size(LogicalSize::new(320.0, 160.0)),
    );
    LaunchBuilder::desktop().with_cfg(cfg).launch(app);
}

fn app() -> Element {
    let mut presses = use_signal(|| 0u32);
    rsx! {
        div {
            style: "padding: 16px; display: flex; flex-direction: column; gap: 10px; font-family: sans-serif;",
            p { style: "margin: 0;", "Pressed {presses} times" }
            button { onclick: move |_| presses += 1, "Press" }
        }
    }
}
