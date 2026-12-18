use std::hint::black_box;
use std::time::{Duration, Instant};
use taut::geom::{Insets, Size, pt};
use taut::{Button, Event, Icon, Length, LocalClipboard, Mods, Rect, Surface, Ui};

const WIDTH: f32 = 1200.0;
const HEIGHT: f32 = 800.0;
const STAR: Icon = Icon::line(
    "M8 2.2 9.8 5.9 13.8 6.4 10.9 9.2 11.6 13.2 8 11.3 4.4 13.2 5.1 9.2 2.2 6.4 6.2 5.9z",
);

fn describe_row(ui: &mut Ui, i: usize, clicks: &mut u64) {
    let t = ui.theme;
    ui.row()
        .h(Length::Px(38.0))
        .gap(8.0)
        .pad((10.0, 5.0))
        .fill(t.panel)
        .radius(6.0)
        .open();
    ui.icon(STAR);
    ui.label("a note with a name");
    ui.note("kb");
    ui.spacer();
    ui.note("today");
    if ui.button(if i % 2 == 0 { "Open" } else { "Edit" }).clicked {
        *clicks += 1;
    }
    ui.close();
}

fn describe(ui: &mut Ui, rows: usize, virtualized: bool, clicks: &mut u64) {
    let t = ui.theme;
    // 44px header bar
    ui.row()
        .h(Length::Px(44.0))
        .pad((10.0, 8.0))
        .gap(8.0)
        .fill(t.panel)
        .open();
    ui.label("Notes");
    ui.spacer();
    if ui.primary_button("Save all").clicked {
        *clicks += 1;
    }
    ui.close();

    // Scroll list of rows (each 38px high, 6px gap => 44px pitch)
    if virtualized {
        ui.column().grow().scroll().pad(10.0).open();
        for i in ui.rows(rows, 44.0) {
            ui.column()
                .h(Length::Px(44.0))
                .pad(Insets { left: 0.0, top: 0.0, right: 0.0, bottom: 6.0 })
                .open();
            describe_row(ui, i, clicks);
            ui.close();
        }
        ui.close(); // closes ui.rows container
        ui.close(); // closes scroll column
    } else {
        ui.column().grow().scroll().pad(10.0).gap(6.0).open();
        for i in 0..rows {
            describe_row(ui, i, clicks);
        }
        ui.close();
    }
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
    let mut ui = Ui::new(taut::platform::system_text(), Box::new(LocalClipboard::default()));
    ui.resize(Size { w: WIDTH, h: HEIGHT }, 1.0);
    let mut clicks = 0u64;
    // Two warmup runs so `ui.rows` measures its scroll viewport and caches glyph runs.
    ui.run(&mut |ui| describe(ui, rows, virtualized, &mut clicks));
    ui.run(&mut |ui| describe(ui, rows, virtualized, &mut clicks));
    let mut screen = Surface::draw(&mut ui, 64);

    // Row 0 starts at y = 44 (header) + 10 (pad) = 54; row center = 54 + 19 = 73, pitch = 44.
    // Button sits on the right side of the 1200px row (around x = 1150).
    let btn_x = 1150.0;
    let btn_y = |row: usize| 73.0 + row as f32 * 44.0;

    // 1. Pointer move onto a button (un-hover previous, hover next, redraw changed pixels)
    let mut at = 0usize;
    let hover_iters = if !virtualized && rows >= 10_000 { 15 } else { 40 };
    // Warmup hover
    ui.event(Event::Move(pt(btn_x, btn_y(0))));
    let c = ui.run(&mut |ui| describe(ui, rows, virtualized, &mut clicks));
    screen.redraw(&mut ui, c);
    let hover_us = best_micros(hover_iters, || {
        at = (at + 1) % 8;
        ui.event(Event::Move(pt(btn_x, btn_y(at))));
        let changed = ui.run(&mut |ui| describe(ui, rows, virtualized, &mut clicks));
        screen.redraw(&mut ui, changed);
    });

    // 2. Click (mean of press and release, to finished pixels)
    ui.event(Event::Move(pt(btn_x, btn_y(1))));
    let c = ui.run(&mut |ui| describe(ui, rows, virtualized, &mut clicks));
    screen.redraw(&mut ui, c);
    let before_clicks = clicks;
    let click_iters = if !virtualized && rows >= 10_000 { 15 } else { 40 };
    let click_us = best_micros(click_iters, || {
        ui.event(Event::Press(Button::Left, Mods::NONE));
        let changed = ui.run(&mut |ui| describe(ui, rows, virtualized, &mut clicks));
        screen.redraw(&mut ui, changed);
        ui.event(Event::Release(Button::Left));
        let changed = ui.run(&mut |ui| describe(ui, rows, virtualized, &mut clicks));
        screen.redraw(&mut ui, changed);
    }) / 2.0;
    assert!(
        clicks > before_clicks,
        "taut click did not hit button (mode={}, rows={rows}, clicks={clicks})",
        if virtualized { "virtualized" } else { "plain" }
    );

    // 3. Whole window redrawn (describe + full 1200x800 pixel redraw)
    let full_rect = Rect { x: 0.0, y: 0.0, w: WIDTH, h: HEIGHT };
    let full_iters = if !virtualized && rows >= 10_000 { 10 } else { 25 };
    let full_redraw_us = best_micros(full_iters, || {
        let _ = ui.run(&mut |ui| describe(ui, rows, virtualized, &mut clicks));
        screen.redraw(&mut ui, full_rect);
    });

    // 4. Quiet pointer move (nothing new under pointer, in ns)
    // Position pointer over empty header space first.
    ui.event(Event::Move(pt(300.0, 20.0)));
    let c = ui.run(&mut |ui| describe(ui, rows, virtualized, &mut clicks));
    screen.redraw(&mut ui, c);

    let quiet_batches = 5;
    let moves_per_batch = 100_000usize;
    let mut best_quiet_ns = f64::MAX;
    for _ in 0..quiet_batches {
        let start = Instant::now();
        for step in 0..moves_per_batch {
            let needs_run = ui.event(Event::Move(pt(300.0 + (step % 2) as f32, 20.0)));
            black_box(needs_run);
            if needs_run {
                let changed = ui.run(&mut |ui| describe(ui, rows, virtualized, &mut clicks));
                screen.redraw(&mut ui, changed);
            }
        }
        let per_move = start.elapsed().as_secs_f64() * 1e9 / moves_per_batch as f64;
        if per_move < best_quiet_ns {
            best_quiet_ns = per_move;
        }
    }

    ResultRow {
        mode: if virtualized { "virtualized" } else { "plain" },
        rows,
        hover_us,
        click_us,
        full_redraw_us,
        quiet_move_ns: best_quiet_ns,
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
        println!("  \"library\": \"taut\",");
        println!("  \"version\": \"0.3.0\",");
        println!("  \"renderer\": \"CPU (Windows system text, finished pixels)\",");
        println!("  \"ends_at\": \"pixels\",");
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
