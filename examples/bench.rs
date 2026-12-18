//! How long the library takes across its main workloads: plain scroll columns, virtualized
//! `ui.rows` lists, rounded shadowed cards with opacity, wrapped text documents, and a million-
//! triangle 3D scene. No window opens: the interface runs and renders into memory, as a window
//! would.
//!   cargo run -p taut --example bench --release
//!   cargo run -p taut --example bench --release -- --json
use std::hint::black_box;
use std::time::{Duration, Instant};
use taut::geom::{Size, pt};
use taut::text::BuiltInFont;
use taut::{Button, Camera, Color, Event, Icon, Length, LocalClipboard, MeshInstance, Mods, Rect, Surface, Ui};

const WINDOW: Size = Size { w: 1200.0, h: 800.0 };
const FULL: Rect = Rect { x: 0.0, y: 0.0, w: WINDOW.w, h: WINDOW.h };
const STAR: Icon = Icon::line("M8 2.2 9.8 5.9 13.8 6.4 10.9 9.2 11.6 13.2 8 11.3 4.4 13.2 5.1 9.2 2.2 6.4 6.2 5.9z");

struct PlainRow {
    rows: usize,
    boxes: usize,
    run_same_us: f64,
    run_pointer_us: f64,
    layout_dirty_us: f64,
    draw_change_us: f64,
    draw_all_us: f64,
    quiet_move_ns: f64,
    press_to_pixels_us: f64,
}

struct VirtualRow {
    rows: usize,
    pointer_move_us: f64,
    click_us: f64,
    draw_all_us: f64,
    quiet_move_ns: f64,
    scroll_step_us: f64,
}

struct CardsResult {
    cards: usize,
    partial_change_us: f64,
    opacity_step_us: f64,
    draw_all_us: f64,
}

struct DocumentResult {
    paragraphs: usize,
    single_label_run_us: f64,
    single_label_draw_us: f64,
    single_label_total_us: f64,
    full_draw_us: f64,
}

struct SceneLook {
    name: &'static str,
    frame_ms: f64,
}

struct SceneResult {
    triangles: usize,
    width: u32,
    height: u32,
    looks: Vec<SceneLook>,
}

struct Results {
    plain_scroll: Vec<PlainRow>,
    virtual_list: Vec<VirtualRow>,
    cards: CardsResult,
    document: DocumentResult,
    scene: SceneResult,
}

/// A fresh headless UI sized to `size` at 1x scale with the built-in font.
fn headless(size: Size) -> Ui {
    let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
    ui.resize(size, 1.0);
    ui
}

/// The time one go of `work` takes, as the quickest of several: in millionths of a second.
fn micros(times: usize, mut work: impl FnMut()) -> f64 {
    let quickest = (0..times).map(|_| (Instant::now(), work()).0.elapsed()).min().unwrap_or(Duration::ZERO);
    quickest.as_secs_f64() * 1e6
}

/// A quiet pointer move over empty bar space, averaged over many events: in nanoseconds.
fn measure_quiet_move(ui: &mut Ui) -> f64 {
    assert!(!ui.event(Event::Move(pt(300.0, 20.0))));
    let moves = 200_000;
    let start = Instant::now();
    for step in 0..moves {
        black_box(ui.event(Event::Move(pt(300.0 + (step % 2) as f32, 20.0))));
    }
    start.elapsed().as_secs_f64() * 1e9 / moves as f64
}

/// A bar and a plain scrollable list of rows, each row seven boxes: the shape of a real window.
fn describe_plain(ui: &mut Ui, rows: usize, pad: f32) {
    let t = ui.theme;
    ui.row().pad((10.0, 8.0)).gap(8.0).fill(t.panel).open();
    ui.label("Notes");
    ui.spacer();
    ui.primary_button("Save all");
    ui.close();
    ui.column().grow().scroll().pad(pad).gap(6.0).open();
    for i in 0..rows {
        ui.row().gap(8.0).pad((10.0, 5.0)).fill(t.panel).radius(6.0).open();
        ui.icon(STAR);
        ui.label("a note with a name");
        ui.note("kb");
        ui.spacer();
        ui.note("today");
        ui.button(if i % 2 == 0 { "Open" } else { "Edit" });
        ui.close();
    }
    ui.close();
}

/// Plain scroll column across 100, 1,000 and 10,000 rows, including a dirty-layout pass.
fn bench_plain_scroll() -> Vec<PlainRow> {
    let mut out = Vec::new();
    for rows in [100, 1000, 10_000] {
        let mut ui = headless(WINDOW);
        ui.run(&mut |ui| describe_plain(ui, rows, 10.0));
        let mut screen = Surface::draw(&mut ui, 64);
        let tries = if rows >= 10_000 { 25 } else { 50 };
        // Nothing happened: the interface is run again and finds nothing to draw.
        let run_same_us = micros(tries, || assert_eq!(ui.run(&mut |ui| describe_plain(ui, rows, 10.0)), Rect::EMPTY));
        // The pointer moves from one row's button to the next row's: two buttons change.
        let mut at = 0;
        let mut changed = Rect::EMPTY;
        let run_pointer_us = micros(tries, || {
            at = (at + 1) % 8;
            ui.event(Event::Move(pt(1150.0, 80.0 + at as f32 * 44.0)));
            changed = ui.run(&mut |ui| describe_plain(ui, rows, 10.0));
        });
        assert_ne!(changed, Rect::EMPTY);
        let draw_change_us = micros(50, || screen.redraw(&mut ui, changed));
        let draw_all_us = micros(10, || screen.redraw(&mut ui, FULL));
        // The pointer moves without coming over anything new: the interface has nothing to do.
        ui.event(Event::Move(pt(300.0, 20.0)));
        ui.run(&mut |ui| describe_plain(ui, rows, 10.0));
        let quiet_move_ns = measure_quiet_move(&mut ui);
        // A button is pressed: from the press to the pixels of the pressed button being there.
        ui.event(Event::Move(pt(1150.0, 124.0)));
        let moved = ui.run(&mut |ui| describe_plain(ui, rows, 10.0));
        screen.redraw(&mut ui, moved);
        let press_tries = if rows >= 10_000 { 20 } else { 50 };
        let press_to_pixels_us = micros(press_tries, || {
            ui.event(Event::Press(Button::Left, Mods::NONE));
            let changed = ui.run(&mut |ui| describe_plain(ui, rows, 10.0));
            screen.redraw(&mut ui, changed);
            ui.event(Event::Release(Button::Left));
            let changed = ui.run(&mut |ui| describe_plain(ui, rows, 10.0));
            screen.redraw(&mut ui, changed);
        }) / 2.0;
        // Toggling the scroll column's padding forces full layout across all boxes.
        let mut wide = false;
        let layout_tries = if rows >= 10_000 { 15 } else { 40 };
        let layout_dirty_us = micros(layout_tries, || {
            wide = !wide;
            let pad = if wide { 11.0 } else { 10.0 };
            let dirty = ui.run(&mut |ui| describe_plain(ui, rows, pad));
            assert_ne!(dirty, Rect::EMPTY);
        });
        out.push(PlainRow { rows, boxes: rows * 7 + 6, run_same_us, run_pointer_us, layout_dirty_us, draw_change_us, draw_all_us, quiet_move_ns, press_to_pixels_us });
    }
    out
}

/// A fixed 44-unit bar over a virtualized `ui.rows` list (38-unit rows with a 6-unit gap),
/// matching the GPUI `uniform_list` comparison shape.
fn describe_virtual(ui: &mut Ui, rows: usize) {
    let t = ui.theme;
    ui.row().h(Length::Px(44.0)).pad((10.0, 8.0)).gap(8.0).fill(t.panel).open();
    ui.label("Notes");
    ui.spacer();
    ui.primary_button("Save all");
    ui.close();
    ui.column().grow().scroll().pad(10.0).open();
    for i in ui.rows(rows, 44.0) {
        ui.column().pad((0.0, 0.0, 0.0, 6.0)).open();
        ui.row().h(Length::Px(38.0)).gap(8.0).pad((10.0, 5.0)).fill(t.panel).radius(6.0).open();
        ui.icon(STAR);
        ui.label("a note with a name");
        ui.note("kb");
        ui.spacer();
        ui.note("today");
        ui.button(if i % 2 == 0 { "Open" } else { "Edit" });
        ui.close();
        ui.close();
    }
    ui.close();
    ui.close();
}

/// Virtualized list across 100, 1,000, 10,000 and 100,000 rows: every interactive timing ends at
/// finished pixels.
fn bench_virtual_list() -> Vec<VirtualRow> {
    let mut out = Vec::new();
    for rows in [100, 1000, 10_000, 100_000] {
        let mut ui = headless(WINDOW);
        ui.run(&mut |ui| describe_virtual(ui, rows));
        let mut screen = Surface::draw(&mut ui, 64);
        // Pointer moves from one visible row's button to the next, through to pixels.
        let mut at = 0;
        let pointer_move_us = micros(50, || {
            at = (at + 1) % 8;
            ui.event(Event::Move(pt(1150.0, 73.0 + at as f32 * 44.0)));
            let changed = ui.run(&mut |ui| describe_virtual(ui, rows));
            assert_ne!(changed, Rect::EMPTY);
            screen.redraw(&mut ui, changed);
        });
        // Click (mean of press and release) on row 1's button, through to pixels.
        ui.event(Event::Move(pt(1150.0, 117.0)));
        let moved = ui.run(&mut |ui| describe_virtual(ui, rows));
        screen.redraw(&mut ui, moved);
        let click_us = micros(50, || {
            ui.event(Event::Press(Button::Left, Mods::NONE));
            let changed = ui.run(&mut |ui| describe_virtual(ui, rows));
            assert_ne!(changed, Rect::EMPTY);
            screen.redraw(&mut ui, changed);
            ui.event(Event::Release(Button::Left));
            let changed = ui.run(&mut |ui| describe_virtual(ui, rows));
            assert_ne!(changed, Rect::EMPTY);
            screen.redraw(&mut ui, changed);
        }) / 2.0;
        // Whole window redraw.
        let draw_all_us = micros(20, || screen.redraw(&mut ui, FULL));
        // Quiet pointer move over empty bar space.
        ui.event(Event::Move(pt(300.0, 20.0)));
        let moved = ui.run(&mut |ui| describe_virtual(ui, rows));
        screen.redraw(&mut ui, moved);
        let quiet_move_ns = measure_quiet_move(&mut ui);
        // Scroll step: one row down with the wheel over the list, through to pixels.
        ui.event(Event::Move(pt(600.0, 400.0)));
        let moved = ui.run(&mut |ui| describe_virtual(ui, rows));
        screen.redraw(&mut ui, moved);
        let scroll_step_us = micros(30, || {
            ui.event(Event::Wheel(0.0, 44.0));
            let changed = ui.run(&mut |ui| describe_virtual(ui, rows));
            assert_ne!(changed, Rect::EMPTY);
            screen.redraw(&mut ui, changed);
        });
        out.push(VirtualRow { rows, pointer_move_us, click_us, draw_all_us, quiet_move_ns, scroll_step_us });
    }
    out
}

/// A 4x4 grid of rounded, shadowed cards filling 1200x800, mixing opaque cards with translucent
/// pills and translucent composited cards.
fn describe_cards(ui: &mut Ui, active: bool, card_opacity: f32) {
    let t = ui.theme;
    ui.grid(4).grow().pad(20.0).gap(16.0).open();
    for i in 0..16 {
        let lit = i == 0 && active;
        let border = if lit { t.accent } else { t.line_strong };
        let card = ui.column().size(278.0, 178.0).pad(14.0).gap(8.0).fill(t.panel).border(border, 1.0).radius(12.0).shadow(12.0);
        if i == 4 {
            card.opacity(card_opacity).open();
        } else if i % 2 == 1 {
            card.opacity(0.85).open();
        } else {
            card.open();
        }
        ui.row().gap(8.0).open();
        ui.icon(STAR);
        ui.text(if lit { "Service live" } else { "Service node" }, t.font.bold(), t.text);
        ui.spacer();
        let pill = ui.row().pad((8.0, 2.0)).fill(if lit { t.accent } else { t.raised }).radius(8.0);
        if i != 4 && i % 2 == 0 {
            pill.opacity(0.8).open();
        } else {
            pill.open();
        }
        ui.note(if lit { "Active" } else { "Idle" });
        ui.close();
        ui.close();
        ui.paragraph("Rounded card with soft elevation shadow, crisp border and status summary.");
        ui.spacer();
        ui.row().gap(8.0).open();
        ui.note("99.98% uptime");
        ui.spacer();
        ui.button(if i % 2 == 0 { "Inspect" } else { "Restart" });
        ui.close();
        ui.close();
    }
    ui.close();
}

/// Rounded cards + shadows + opacity at 1200x800: partial card update, cached opacity step, and
/// full window redraw.
fn bench_cards() -> CardsResult {
    let mut ui = headless(WINDOW);
    let (mut active, mut card_opacity) = (false, 0.85f32);
    ui.run(&mut |ui| describe_cards(ui, active, card_opacity));
    let mut screen = Surface::draw(&mut ui, 64);
    // Partial change: toggle card 0's highlight state and redraw only its dirty region.
    let partial_change_us = micros(30, || {
        active = !active;
        let changed = ui.run(&mut |ui| describe_cards(ui, active, card_opacity));
        assert_ne!(changed, Rect::EMPTY);
        assert!(changed.w < 400.0 && changed.h < 300.0);
        screen.redraw(&mut ui, changed);
    });
    // Opacity change on a translucent card: exercises the cached layer re-blend path.
    let opacity_step_us = micros(30, || {
        card_opacity = if card_opacity > 0.8 { 0.70 } else { 0.85 };
        let changed = ui.run(&mut |ui| describe_cards(ui, active, card_opacity));
        assert_ne!(changed, Rect::EMPTY);
        screen.redraw(&mut ui, changed);
    });
    // Full redraw of all 16 rounded shadowed cards and opacity layers.
    let draw_all_us = micros(15, || screen.redraw(&mut ui, FULL));
    CardsResult { cards: 16, partial_change_us, opacity_step_us, draw_all_us }
}

/// Deterministic multi-sentence paragraphs with varied phrasing for the wrapped document benchmark.
fn document_paragraphs(count: usize) -> Vec<String> {
    const LEADS: [&str; 5] = [
        "Immediate-mode layouts describe every visible box in a single flat pass,",
        "Software rendering into a reusable strip buffer keeps memory traffic tight,",
        "Incremental damage tracking limits pixel work to the exact regions that moved,",
        "Line breaking measures runs once per font scale and wraps paragraphs to width,",
        "Scrollable documents place long prose inside a clipped column without back buffers,",
    ];
    const BODIES: [&str; 4] = [
        "so small edits such as toggling a status indicator avoid repainting untouched text below.",
        "allowing full-window redraws to stream through cache while idle windows consume zero CPU.",
        "keeping pointer hover, button clicks and document navigation crisp even on modest hardware.",
        "and preserving predictable frame times across dense prose, structured lists and complex views.",
    ];
    const TAILS: [&str; 3] = [
        "Each section carries distinct copy so measurement and wrapping reflect real reading screens.",
        "Width constraints flow down cleanly from the viewport padding into every wrapped line.",
        "This gives an honest baseline for both full-page painting and targeted single-label updates.",
    ];
    (0..count).map(|i| format!("Section {}: {} {} {}", i + 1, LEADS[i % LEADS.len()], BODIES[(i / 2) % BODIES.len()], TAILS[(i / 3) % TAILS.len()])).collect()
}

/// A header bar with a changing status label over a scrollable 100-paragraph wrapped document.
fn describe_document(ui: &mut Ui, paragraphs: &[String], status: &str) {
    let t = ui.theme;
    ui.row().h(Length::Px(44.0)).pad((20.0, 10.0)).gap(12.0).fill(t.panel).open();
    ui.text("Document", t.font.bold(), t.text);
    ui.spacer();
    ui.label(status);
    ui.close();
    ui.column().grow().scroll().pad((160.0, 20.0)).gap(14.0).open();
    for paragraph in paragraphs {
        ui.paragraph(paragraph);
    }
    ui.close();
}

/// Wrapped text document (100 paragraphs at 1200x800): full draw and single-label change.
fn bench_document() -> DocumentResult {
    let paragraphs = document_paragraphs(100);
    let mut ui = headless(WINDOW);
    let mut saved = true;
    ui.run(&mut |ui| describe_document(ui, &paragraphs, "Saved"));
    let mut screen = Surface::draw(&mut ui, 64);
    // Single-label change: run alone, draw alone, and combined end-to-end.
    let mut changed = Rect::EMPTY;
    let single_label_run_us = micros(20, || {
        saved = !saved;
        let status = if saved { "Saved" } else { "Draft" };
        changed = ui.run(&mut |ui| describe_document(ui, &paragraphs, status));
        assert_ne!(changed, Rect::EMPTY);
    });
    assert!(changed.h < 60.0);
    let single_label_draw_us = micros(50, || screen.redraw(&mut ui, changed));
    let single_label_total_us = micros(20, || {
        saved = !saved;
        let status = if saved { "Saved" } else { "Draft" };
        let dirty = ui.run(&mut |ui| describe_document(ui, &paragraphs, status));
        assert_ne!(dirty, Rect::EMPTY);
        screen.redraw(&mut ui, dirty);
    });
    // Full viewport redraw of wrapped paragraphs.
    let full_draw_us = micros(20, || screen.redraw(&mut ui, FULL));
    DocumentResult { paragraphs: paragraphs.len(), single_label_run_us, single_label_draw_us, single_label_total_us, full_draw_us }
}

/// A hilly sheet of so many squares each way, two triangles to a square.
fn hills(across: u32) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    let (mut points, mut triangles) = (Vec::new(), Vec::new());
    for at in 0..(across + 1) * (across + 1) {
        let (x, z) = ((at % (across + 1)) as f32 / across as f32 - 0.5, (at / (across + 1)) as f32 / across as f32 - 0.5);
        points.push([x * 100.0, ((x * 23.0).sin() + (z * 17.0).cos()) * 3.5, z * 100.0]);
    }
    for at in (0..(across + 1) * across).filter(|at| at % (across + 1) != across) {
        triangles.extend([[at, at + 1, at + across + 1], [at + 1, at + across + 2, at + across + 1]]);
    }
    (points, triangles)
}

/// A scene of a million triangles that fills a window of 1920 by 1080, seen from a place
/// that moves a little with every frame: how long a frame takes, from describing the window
/// to its pixels being there. With TAUT_BENCH_SHOT set to a file's name, the last picture
/// is written there as a PNG.
fn bench_scenes() -> SceneResult {
    let mut ui = headless(Size { w: 1920.0, h: 1080.0 });
    let (points, triangles) = hills(708);
    let count = triangles.len();
    let body = ui.add_mesh(points, triangles);
    let (ground, fill, line) = (Color::rgb(0x10141a), Color::rgb(0x4080c0), Color::rgb(0xd8e4f0));
    let looks_spec = [("filled, in light", body.filled(fill)), ("filled, with outlines", body.filled(fill).outlined(line.with_alpha(0.5))), ("outlines alone", body.outlined(line))];
    let mut looks = Vec::new();
    for (name, shown) in looks_spec {
        let mut frame = 0;
        let describe = |ui: &mut Ui, frame: i32| {
            let view = Camera::look_at([frame as f32 * 0.25 - 4.0, 40.0, -90.0], [0.0, 0.0, 0.0]);
            ui.el().grow().fill(ground).scene(&view, &[shown as MeshInstance]).show();
        };
        ui.run(&mut |ui| describe(ui, 0));
        let mut screen = Surface::draw(&mut ui, 64);
        let took = micros(25, || {
            frame += 1;
            let changed = ui.run(&mut |ui| describe(ui, frame % 32));
            screen.redraw(&mut ui, changed);
        });
        looks.push(SceneLook { name, frame_ms: took / 1000.0 });
        if let Some(file) = std::env::var_os("TAUT_BENCH_SHOT").filter(|_| name.contains("with")) {
            std::fs::write(file, screen.to_png()).expect("the picture could not be written");
        }
    }
    SceneResult { triangles: count, width: 1920, height: 1080, looks }
}

/// Prints all benchmark results as human-readable tables.
fn print_tables(results: &Results) {
    println!("plain scroll column (1200x800)");
    println!(
        "{:>7} {:>7} {:>12} {:>13} {:>13} {:>14} {:>12} {:>14} {:>16}",
        "rows", "boxes", "run, same", "run, pointer", "layout dirty", "draw a change", "draw it all", "a quiet move", "press to pixels"
    );
    for r in &results.plain_scroll {
        println!(
            "{:>7} {:>7} {:>9.0} µs {:>10.0} µs {:>10.0} µs {:>11.0} µs {:>9.0} µs {:>11.0} ns {:>13.0} µs",
            r.rows, r.boxes, r.run_same_us, r.run_pointer_us, r.layout_dirty_us, r.draw_change_us, r.draw_all_us, r.quiet_move_ns, r.press_to_pixels_us
        );
    }

    println!("\nvirtualized list (ui.rows, 1200x800, bar 44, rows 38, gap 6)");
    println!("{:>7} {:>14} {:>12} {:>13} {:>14} {:>13}", "rows", "pointer move", "click", "draw it all", "a quiet move", "scroll step");
    for r in &results.virtual_list {
        println!("{:>7} {:>11.0} µs {:>9.0} µs {:>10.0} µs {:>11.0} ns {:>10.0} µs", r.rows, r.pointer_move_us, r.click_us, r.draw_all_us, r.quiet_move_ns, r.scroll_step_us);
    }

    let c = &results.cards;
    println!("\nrounded cards + shadows + opacity ({} cards, 1200x800)", c.cards);
    println!("{:>24} {:>8.0} µs", "partial change", c.partial_change_us);
    println!("{:>24} {:>8.0} µs", "opacity step", c.opacity_step_us);
    println!("{:>24} {:>8.0} µs", "full redraw", c.draw_all_us);

    let d = &results.document;
    println!("\nwrapped text document ({} paragraphs, 1200x800)", d.paragraphs);
    println!("{:>24} {:>8.0} µs", "single-label run", d.single_label_run_us);
    println!("{:>24} {:>8.0} µs", "single-label draw", d.single_label_draw_us);
    println!("{:>24} {:>8.0} µs", "single-label total", d.single_label_total_us);
    println!("{:>24} {:>8.0} µs", "full draw", d.full_draw_us);

    let s = &results.scene;
    println!("\na scene of {} triangles in a window of {} by {}, the eye moving", s.triangles, s.width, s.height);
    for look in &s.looks {
        println!("{:>24} {:>7.2} ms a frame", look.name, look.frame_ms);
    }
}

/// Prints all benchmark results as a single valid JSON object for automated before/after diffing.
fn print_json(results: &Results) {
    println!("{{");
    println!("  \"plain_scroll\": [");
    for (i, r) in results.plain_scroll.iter().enumerate() {
        let comma = if i + 1 < results.plain_scroll.len() { "," } else { "" };
        println!(
            "    {{\"rows\": {}, \"boxes\": {}, \"run_same_us\": {:.3}, \"run_pointer_us\": {:.3}, \"layout_dirty_us\": {:.3}, \"draw_change_us\": {:.3}, \"draw_all_us\": {:.3}, \"quiet_move_ns\": {:.3}, \"press_to_pixels_us\": {:.3}}}{comma}",
            r.rows, r.boxes, r.run_same_us, r.run_pointer_us, r.layout_dirty_us, r.draw_change_us, r.draw_all_us, r.quiet_move_ns, r.press_to_pixels_us
        );
    }
    println!("  ],");
    println!("  \"virtual_list\": [");
    for (i, r) in results.virtual_list.iter().enumerate() {
        let comma = if i + 1 < results.virtual_list.len() { "," } else { "" };
        println!(
            "    {{\"rows\": {}, \"pointer_move_us\": {:.3}, \"click_us\": {:.3}, \"draw_all_us\": {:.3}, \"quiet_move_ns\": {:.3}, \"scroll_step_us\": {:.3}}}{comma}",
            r.rows, r.pointer_move_us, r.click_us, r.draw_all_us, r.quiet_move_ns, r.scroll_step_us
        );
    }
    println!("  ],");
    let c = &results.cards;
    println!("  \"cards\": {{\"cards\": {}, \"partial_change_us\": {:.3}, \"opacity_step_us\": {:.3}, \"draw_all_us\": {:.3}}},", c.cards, c.partial_change_us, c.opacity_step_us, c.draw_all_us);
    let d = &results.document;
    println!(
        "  \"document\": {{\"paragraphs\": {}, \"single_label_run_us\": {:.3}, \"single_label_draw_us\": {:.3}, \"single_label_total_us\": {:.3}, \"full_draw_us\": {:.3}}},",
        d.paragraphs, d.single_label_run_us, d.single_label_draw_us, d.single_label_total_us, d.full_draw_us
    );
    let s = &results.scene;
    println!("  \"scene\": {{");
    println!("    \"triangles\": {},", s.triangles);
    println!("    \"width\": {},", s.width);
    println!("    \"height\": {},", s.height);
    println!("    \"looks\": [");
    for (i, look) in s.looks.iter().enumerate() {
        let comma = if i + 1 < s.looks.len() { "," } else { "" };
        println!("      {{\"name\": \"{}\", \"frame_ms\": {:.3}}}{comma}", look.name, look.frame_ms);
    }
    println!("    ]");
    println!("  }}");
    println!("}}");
}

fn main() {
    let json = std::env::args().any(|a| a == "--json");
    let results = Results { plain_scroll: bench_plain_scroll(), virtual_list: bench_virtual_list(), cards: bench_cards(), document: bench_document(), scene: bench_scenes() };
    if json {
        print_json(&results);
    } else {
        print_tables(&results);
    }
}
