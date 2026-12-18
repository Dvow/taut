use std::hint::black_box;
use std::time::{Duration, Instant};

use egui::{
    Align, Color32, Context, CornerRadius, Event, Frame, Layout, Margin, Modifiers, PointerButton,
    Pos2, RawInput, Rect, ScrollArea, Sense, Vec2, pos2, vec2,
};

const WIDTH: f32 = 1200.0;
const HEIGHT: f32 = 800.0;

fn draw_row(
    ui: &mut egui::Ui,
    i: usize,
    clicks: &mut u64,
    recorded_btns: &mut Option<Vec<Pos2>>,
) {
    let frame = Frame::new()
        .fill(Color32::from_rgb(0x2e, 0x30, 0x38))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(10, 5));

    frame.show(ui, |ui| {
        ui.set_height(28.0); // 28 + 5 + 5 = 38px total row height
        ui.set_width(ui.available_width());
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            // Icon / badge
            let (icon_rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
            ui.painter().rect_filled(icon_rect, 3.0, Color32::from_rgb(0xd9, 0xb8, 0x40));
            ui.label("a note with a name");
            ui.weak("kb");

            // Right-aligned date + button
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let resp = ui.button(if i % 2 == 0 { "Open" } else { "Edit" });
                if resp.clicked() {
                    *clicks += 1;
                }
                if let Some(btns) = recorded_btns.as_mut() {
                    if i < 8 {
                        btns.push(resp.rect.center());
                    }
                }
                ui.weak("today");
            });
        });
    });
}

fn step_frame(
    ctx: &Context,
    rows: usize,
    virtualized: bool,
    events: Vec<Event>,
    clicks: &mut u64,
    mut recorded_btns: Option<&mut Vec<Pos2>>,
) {
    let raw = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(WIDTH, HEIGHT))),
        events,
        ..Default::default()
    };

    let output = ctx.run_ui(raw, |ui| {
        // 44px header bar
        egui::Panel::top("header")
            .exact_size(44.0)
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(0x28, 0x2a, 0x30))
                    .inner_margin(Margin::symmetric(10, 8)),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label("Notes");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Save all").clicked() {
                            *clicks += 1;
                        }
                    });
                });
            });

        // Main scroll area
        egui::CentralPanel::default()
            .frame(Frame::new().fill(Color32::from_rgb(0x1b, 0x1c, 0x20)).inner_margin(10.0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                let mut rec = if recorded_btns.is_some() { Some(Vec::new()) } else { None };
                if virtualized {
                    ScrollArea::vertical().show_rows(ui, 38.0, rows, |ui, row_range| {
                        for i in row_range {
                            draw_row(ui, i, clicks, &mut rec);
                        }
                    });
                } else {
                    ScrollArea::vertical().show(ui, |ui| {
                        for i in 0..rows {
                            draw_row(ui, i, clicks, &mut rec);
                        }
                    });
                }
                if let (Some(dst), Some(src)) = (recorded_btns.as_deref_mut(), rec) {
                    *dst = src;
                }
            });
    });

    let primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
    black_box(primitives.len());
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
    let ctx = Context::default();
    let mut clicks = 0u64;
    let mut btn_centers = Vec::new();

    // Warmup & record actual button centers
    step_frame(&ctx, rows, virtualized, vec![Event::PointerMoved(pos2(300.0, 20.0))], &mut clicks, None);
    step_frame(
        &ctx,
        rows,
        virtualized,
        vec![Event::PointerMoved(pos2(300.0, 20.0))],
        &mut clicks,
        Some(&mut btn_centers),
    );
    assert!(btn_centers.len() >= 2, "failed to record egui button positions");

    let iters = if !virtualized && rows >= 10_000 { 6 } else if !virtualized && rows >= 1_000 { 12 } else { 30 };

    // 1. Pointer move onto a button (egui runs full layout + tessellation)
    let mut at = 0usize;
    let hover_us = best_micros(iters, || {
        at = (at + 1) % btn_centers.len();
        step_frame(
            &ctx,
            rows,
            virtualized,
            vec![Event::PointerMoved(btn_centers[at])],
            &mut clicks,
            None,
        );
    });

    // 2. Click (mean of press and release frames)
    let target = btn_centers[1];
    step_frame(&ctx, rows, virtualized, vec![Event::PointerMoved(target)], &mut clicks, None);
    let before = clicks;
    let click_us = best_micros(iters, || {
        step_frame(
            &ctx,
            rows,
            virtualized,
            vec![
                Event::PointerMoved(target),
                Event::PointerButton {
                    pos: target,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            &mut clicks,
            None,
        );
        step_frame(
            &ctx,
            rows,
            virtualized,
            vec![
                Event::PointerMoved(target),
                Event::PointerButton {
                    pos: target,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            &mut clicks,
            None,
        );
    }) / 2.0;
    assert!(
        clicks > before,
        "egui click did not hit button (mode={}, rows={rows})",
        if virtualized { "virtualized" } else { "plain" }
    );

    // 3. Whole window redrawn (egui always rebuilds & tessellates the entire window)
    let full_redraw_us = best_micros(iters, || {
        step_frame(&ctx, rows, virtualized, vec![], &mut clicks, None);
    });

    // 4. Quiet pointer move (egui runs a full frame on every mouse move)
    let mut step = 0usize;
    let quiet_move_ns = best_micros(iters, || {
        step += 1;
        step_frame(
            &ctx,
            rows,
            virtualized,
            vec![Event::PointerMoved(pos2(300.0 + (step % 2) as f32, 20.0))],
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
        println!("  \"library\": \"egui\",");
        println!("  \"version\": \"0.38.1\",");
        println!("  \"renderer\": \"egui CPU layout + tessellation (ends at GPU triangles, no raster)\",");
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
