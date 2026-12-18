use eframe::egui;

struct HelloApp {
    presses: u32,
}

impl eframe::App for HelloApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.add_space(8.0);
            ui.label(format!("Pressed {} times", self.presses));
            ui.add_space(4.0);
            if ui.button("Press").clicked() {
                self.presses += 1;
            }
        });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([320.0, 160.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Hello",
        options,
        Box::new(|_cc| Ok(Box::new(HelloApp { presses: 0 }))),
    )
}
