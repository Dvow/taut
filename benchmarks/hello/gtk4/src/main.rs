use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4::{Application, ApplicationWindow, Box as GtkBox, Button, Label, Orientation};

fn main() {
    let app = Application::builder().application_id("dev.taut.bench.hello").build();
    app.connect_activate(|app| {
        let presses = Rc::new(Cell::new(0u32));
        let label = Label::new(Some("Pressed 0 times"));
        let button = Button::with_label("Press");

        let label_clone = label.clone();
        let presses_clone = Rc::clone(&presses);
        button.connect_clicked(move |_| {
            let next = presses_clone.get() + 1;
            presses_clone.set(next);
            label_clone.set_label(&format!("Pressed {next} times"));
        });

        let container = GtkBox::new(Orientation::Vertical, 10);
        container.set_margin_top(16);
        container.set_margin_bottom(16);
        container.set_margin_start(16);
        container.set_margin_end(16);
        container.append(&label);
        container.append(&button);

        let window = ApplicationWindow::builder()
            .application(app)
            .title("Hello")
            .default_width(320)
            .default_height(160)
            .child(&container)
            .build();
        window.present();
    });
    app.run();
}
