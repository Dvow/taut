slint::slint! {
    import { Button, VerticalBox } from "std-widgets.slint";

    export component HelloWindow inherits Window {
        title: "Hello";
        width: 320px;
        height: 160px;
        in-out property <int> presses: 0;

        VerticalBox {
            padding: 16px;
            spacing: 10px;
            Text {
                text: "Pressed " + root.presses + " times";
            }
            Button {
                text: "Press";
                clicked => {
                    root.presses += 1;
                }
            }
        }
    }
}

fn main() -> Result<(), slint::PlatformError> {
    HelloWindow::new()?.run()
}
