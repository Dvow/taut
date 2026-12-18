use iced::widget::{button, column, text};
use iced::{Element, Size};

#[derive(Default)]
struct Hello {
    presses: u32,
}

#[derive(Debug, Clone, Copy)]
enum Message {
    Press,
}

impl Hello {
    fn update(&mut self, message: Message) {
        match message {
            Message::Press => self.presses += 1,
        }
    }

    fn view(&self) -> Element<'_, Message> {
        column![
            text(format!("Pressed {} times", self.presses)),
            button("Press").on_press(Message::Press),
        ]
        .padding(16)
        .spacing(10)
        .into()
    }
}

fn main() -> iced::Result {
    iced::application(Hello::default, Hello::update, Hello::view)
        .title("Hello")
        .window_size(Size::new(320.0, 160.0))
        .run()
}
