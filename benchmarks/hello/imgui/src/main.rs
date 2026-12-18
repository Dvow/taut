//! Minimal Dear ImGui "Hello" frame (core imgui library only — Dear ImGui does not ship a
//! windowing or GPU renderer backend).
use std::hint::black_box;

fn main() {
    let mut ctx = imgui::Context::create();
    ctx.set_ini_filename(None);
    ctx.fonts().build_rgba32_texture();
    ctx.io_mut().display_size = [320.0, 160.0];
    ctx.io_mut().delta_time = 1.0 / 60.0;

    let mut presses = 0u32;
    let ui = ctx.frame();
    ui.window("Hello")
        .position([0.0, 0.0], imgui::Condition::Always)
        .size([320.0, 160.0], imgui::Condition::Always)
        .build(|| {
            ui.text(format!("Pressed {presses} times"));
            if ui.button("Press") {
                presses += 1;
            }
        });
    let draw_data = ctx.render();
    black_box((presses, draw_data.total_vtx_count, draw_data.total_idx_count));
}
