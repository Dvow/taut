use std::hint::black_box;
use std::time::{Duration, Instant};

const WIDTH: f32 = 1200.0;
const HEIGHT: f32 = 800.0;

fn draw_row(
    ui: &imgui::Ui,
    i: usize,
    clicks: &mut u64,
    recorded_btns: &mut Option<Vec<[f32; 2]>>,
) {
    let _id = ui.push_id_usize(i);
    let p = ui.cursor_screen_pos();
    let avail_w = ui.content_region_avail()[0];
    if p[1] + 38.0 >= 44.0 && p[1] <= HEIGHT {
        let draw = ui.get_window_draw_list();
        draw.add_rect(p, [p[0] + avail_w, p[1] + 38.0], [0.18, 0.19, 0.22, 1.0])
            .filled(true)
            .rounding(6.0)
            .build();

        // Small star/badge icon box
        draw.add_rect([p[0] + 10.0, p[1] + 11.0], [p[0] + 26.0, p[1] + 27.0], [0.85, 0.72, 0.25, 1.0])
            .filled(true)
            .rounding(3.0)
            .build();
    }

    ui.set_cursor_screen_pos([p[0] + 34.0, p[1] + 11.0]);
    ui.text("a note with a name");
    ui.same_line_with_spacing(0.0, 8.0);
    ui.text_disabled("kb");

    let right_x = p[0] + avail_w - 115.0;
    ui.set_cursor_screen_pos([right_x, p[1] + 11.0]);
    ui.text_disabled("today");

    ui.set_cursor_screen_pos([p[0] + avail_w - 68.0, p[1] + 6.0]);
    let label = if i % 2 == 0 { "Open" } else { "Edit" };
    if ui.button_with_size(label, [58.0, 26.0]) {
        *clicks += 1;
    }
    if let Some(btns) = recorded_btns.as_mut() {
        if i < 8 {
            let min = ui.item_rect_min();
            let max = ui.item_rect_max();
            btns.push([(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5]);
        }
    }

    // Advance cursor to exactly 38px row height + 6px gap = 44px pitch
    ui.set_cursor_screen_pos([p[0], p[1] + 44.0]);
    ui.dummy([0.0, 0.0]);
}

fn step_frame(
    ctx: &mut imgui::Context,
    rows: usize,
    virtualized: bool,
    mouse_pos: [f32; 2],
    mouse_down: bool,
    clicks: &mut u64,
    mut recorded_btns: Option<&mut Vec<[f32; 2]>>,
) {
    {
        let io = ctx.io_mut();
        io.display_size = [WIDTH, HEIGHT];
        io.delta_time = 1.0 / 60.0;
        io.mouse_pos = mouse_pos;
        io.mouse_down[0] = mouse_down;
    }

    {
        let ui = ctx.frame();
        let _pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
        let _gap = ui.push_style_var(imgui::StyleVar::ItemSpacing([0.0, 0.0]));
        ui.window("bench")
            .position([0.0, 0.0], imgui::Condition::Always)
            .size([WIDTH, HEIGHT], imgui::Condition::Always)
            .no_decoration()
            .movable(false)
            .resizable(false)
            .build(|| {
                // 44px header bar
                {
                    let draw = ui.get_window_draw_list();
                    draw.add_rect([0.0, 0.0], [WIDTH, 44.0], [0.16, 0.17, 0.20, 1.0])
                        .filled(true)
                        .build();
                }
                ui.set_cursor_screen_pos([10.0, 14.0]);
                ui.text("Notes");
                ui.set_cursor_screen_pos([WIDTH - 88.0, 8.0]);
                if ui.button_with_size("Save all", [78.0, 28.0]) {
                    *clicks += 1;
                }

                // Scroll region
                ui.set_cursor_screen_pos([0.0, 44.0]);
                let _child_pad = ui.push_style_var(imgui::StyleVar::WindowPadding([10.0, 10.0]));
                ui.child_window("list")
                    .size([WIDTH, HEIGHT - 44.0])
                    .build(|| {
                        let mut rec = if recorded_btns.is_some() { Some(Vec::new()) } else { None };
                        if virtualized {
                            let clipper = imgui::ListClipper::new(rows as i32)
                                .items_height(44.0)
                                .begin(ui);
                            for idx in clipper.iter() {
                                draw_row(ui, idx as usize, clicks, &mut rec);
                            }
                        } else {
                            for i in 0..rows {
                                draw_row(ui, i, clicks, &mut rec);
                            }
                        }
                        if let (Some(dst), Some(src)) = (recorded_btns.as_deref_mut(), rec) {
                            *dst = src;
                        }
                    });
            });
    }

    let draw_data = ctx.render();
    black_box((draw_data.total_vtx_count, draw_data.total_idx_count));
}

fn best_micros(times: usize, mut work: impl FnMut()) -> f64 {
    let mut best = Duration::MAX;
    for _ in 0..times {
        let start = Instant::now();
        work();
        let dt = start.elapsed();
        if dt < best {
            best = dt;
        }
    }
    best.as_secs_f64() * 1e6
}

struct ResultRow {
    mode: &'static str,
    rows: usize,
    hover_us: f64,
    click_us: f64,
    full_redraw_us: f64,
    quiet_move_ns: f64,
}

fn bench_case(rows: usize, virtualized: bool) -> ResultRow {
    let mut ctx = imgui::Context::create();
    ctx.set_ini_filename(None);
    ctx.io_mut()
        .backend_flags
        .insert(imgui::BackendFlags::RENDERER_HAS_VTX_OFFSET);
    ctx.fonts().build_rgba32_texture();

    let mut clicks = 0u64;
    let mut btn_centers = Vec::new();
    // Warmup & record actual button centers
    step_frame(&mut ctx, rows, virtualized, [300.0, 20.0], false, &mut clicks, None);
    step_frame(
        &mut ctx,
        rows,
        virtualized,
        [300.0, 20.0],
        false,
        &mut clicks,
        Some(&mut btn_centers),
    );
    assert!(btn_centers.len() >= 2, "failed to record imgui button positions");

    let iters = if !virtualized && rows >= 10_000 { 15 } else { 40 };

    // 1. Pointer move onto a button (one full Dear ImGui frame -> triangle lists)
    let mut at = 0usize;
    let hover_us = best_micros(iters, || {
        at = (at + 1) % btn_centers.len();
        step_frame(&mut ctx, rows, virtualized, btn_centers[at], false, &mut clicks, None);
    });

    // 2. Click (mean of press and release frames)
    let target = btn_centers[1];
    step_frame(&mut ctx, rows, virtualized, target, false, &mut clicks, None);
    let before = clicks;
    let click_us = best_micros(iters, || {
        step_frame(&mut ctx, rows, virtualized, target, true, &mut clicks, None);
        step_frame(&mut ctx, rows, virtualized, target, false, &mut clicks, None);
    }) / 2.0;
    assert!(
        clicks > before,
        "imgui click did not hit button (mode={}, rows={rows})",
        if virtualized { "virtualized" } else { "plain" }
    );

    // 3. Whole window redrawn (Dear ImGui always builds the entire frame's draw lists)
    let full_redraw_us = best_micros(iters, || {
        step_frame(&mut ctx, rows, virtualized, [300.0, 20.0], false, &mut clicks, None);
    });

    // 4. Quiet pointer move (Dear ImGui has no retained diffing; every mouse move runs a frame)
    let quiet_iters = if !virtualized && rows >= 10_000 { 10 } else { 30 };
    let mut step = 0usize;
    let quiet_move_ns = best_micros(quiet_iters, || {
        step += 1;
        step_frame(
            &mut ctx,
            rows,
            virtualized,
            [300.0 + (step % 2) as f32, 20.0],
            false,
            &mut clicks,
            None,
        );
    }) * 1000.0;

    ResultRow {
        mode: if virtualized { "virtualized" } else { "plain" },
        rows,
        hover_us,
        click_us,
        full_redraw_us,
        quiet_move_ns,
    }
}

fn main() {
    let json = std::env::args().any(|a| a == "--json");
    let mut results = Vec::new();
    for virtualized in [true, false] {
        for rows in [100, 1_000, 10_000] {
            results.push(bench_case(rows, virtualized));
        }
    }

    if json {
        println!("{{");
        println!("  \"library\": \"imgui\",");
        println!("  \"version\": \"0.12.0\",");
        println!("  \"renderer\": \"Dear ImGui CPU draw lists (ends at GPU triangles, no raster)\",");
        println!("  \"ends_at\": \"gpu_triangles\",");
        println!("  \"modes\": [");
        for (idx, r) in results.iter().enumerate() {
            let comma = if idx + 1 < results.len() { "," } else { "" };
            println!(
                "    {{\"mode\": \"{}\", \"rows\": {}, \"hover_us\": {:.2}, \"click_us\": {:.2}, \"full_redraw_us\": {:.2}, \"quiet_move_ns\": {:.2}}}{}",
                r.mode, r.rows, r.hover_us, r.click_us, r.full_redraw_us, r.quiet_move_ns, comma
            );
        }
        println!("  ]");
        println!("}}");
    } else {
        println!(
            "{:<12} {:>7} {:>12} {:>12} {:>14} {:>14}",
            "mode", "rows", "hover (us)", "click (us)", "redraw (us)", "quiet (ns)"
        );
        for r in &results {
            println!(
                "{:<12} {:>7} {:>12.1} {:>12.1} {:>14.1} {:>14.1}",
                r.mode, r.rows, r.hover_us, r.click_us, r.full_redraw_us, r.quiet_move_ns
            );
        }
    }
}
