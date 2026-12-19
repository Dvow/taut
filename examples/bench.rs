//! How long the library takes across its main workloads: plain scroll columns, virtualized
//! `ui.rows` lists, rounded shadowed cards with opacity, wrapped text documents, a 100k-line
//! `CodeEditor`, a 4K dense text grid, and a million-triangle 3D scene. No window opens: the
//! interface runs and renders into memory, as a window would.
//!   cargo run -p taut --example bench --release
//!   cargo run -p taut --example bench --release -- --json
use std::fmt::Write as _;
use std::hint::black_box;
use std::time::{Duration, Instant};
use taut::geom::{Size, pt};
use taut::text::BuiltInFont;
use taut::{Button, Camera, CodeEditor, Color, Event, Icon, Key, Length, LocalClipboard, MeshInstance, Mods, Rect, Surface, Syntax, Ui};

const WINDOW: Size = Size { w: 1200.0, h: 800.0 };
const FULL: Rect = Rect { x: 0.0, y: 0.0, w: WINDOW.w, h: WINDOW.h };
const WINDOW_4K: Size = Size { w: 3840.0, h: 2160.0 };
const FULL_4K: Rect = Rect { x: 0.0, y: 0.0, w: WINDOW_4K.w, h: WINDOW_4K.h };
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

struct CodeEditorResult {
    lines: usize,
    bytes: usize,
    type_char_us: f64,
    scroll_50k_cold_us: f64,
    scroll_50k_us: f64,
}

struct TextGrid4kResult {
    width: u32,
    height: u32,
    panes: usize,
    rows_per_pane: usize,
    total_rows: usize,
    single_edit_run_us: f64,
    single_edit_draw_us: f64,
    single_edit_total_us: f64,
    full_draw_us: f64,
    full_upload_bytes: usize,
    partial_upload_bytes: usize,
}

struct MemoIdeResult {
    sidebar_rows: usize,
    plain_run_us: f64,
    memo_run_us: f64,
    memo_total_us: f64,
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
    code_editor: CodeEditorResult,
    text_grid_4k: TextGrid4kResult,
    memo_ide: MemoIdeResult,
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

/// Generates a deterministic realistic Rust source file of `lines` lines (~4.1 MB at 100k lines).
fn code_editor_source(lines: usize) -> String {
    let mut out = String::with_capacity(lines * 44);
    for i in 0..lines {
        let b = i / 10;
        match i % 10 {
            0 => _ = writeln!(out, "// Module {b}: syntax, layout and damage pass"),
            1 => _ = writeln!(out, "pub struct Node{b} {{ pub id: usize, pub span: u32 }}"),
            2 => _ = writeln!(out, "impl Node{b} {{"),
            3 => _ = writeln!(out, "    pub fn step(&self, count: usize) -> Option<usize> {{"),
            4 => _ = writeln!(out, "        let mut acc: usize = count.saturating_add({b}) + 0x10;"),
            5 => _ = writeln!(out, "        let tag = \"node_{b}_ready\"; // cached label"),
            6 => _ = writeln!(out, "        if acc > 1024 && !tag.is_empty() {{ return Some(acc); }}"),
            7 => _ = writeln!(out, "        Some(self.id.wrapping_add(self.span as usize))"),
            8 => _ = writeln!(out, "    }}"),
            _ => _ = writeln!(out, "}}"),
        }
    }
    out
}

/// 100,000-line Rust `CodeEditor` (~4 MB): single-character typing through to pixels, cold jump
/// to line 50,000 (including syntax state scan), and steady-state scroll to line 50,000 + redraw.
fn bench_code_editor() -> CodeEditorResult {
    const LINES: usize = 100_000;
    const TARGET_LINE: usize = 50_000;
    let source = code_editor_source(LINES);
    let bytes = source.len();
    let mut code = CodeEditor::new(source, &Syntax::RUST);
    let mut ui = headless(WINDOW);
    // Two runs settle the measured viewport size before drawing the initial surface.
    ui.run(&mut |ui| {
        ui.code_editor(&mut code, "Source");
    });
    ui.run(&mut |ui| {
        ui.code_editor(&mut code, "Source");
    });
    let mut screen = Surface::draw(&mut ui, 64);

    // Focus the editor near the top of the file so edits exercise full buffer maintenance.
    ui.event(Event::Move(pt(220.0, 40.0)));
    ui.event(Event::Press(Button::Left, Mods::NONE));
    let changed = ui.run(&mut |ui| {
        ui.code_editor(&mut code, "Source");
    });
    screen.redraw(&mut ui, changed);
    ui.event(Event::Release(Button::Left));
    let changed = ui.run(&mut |ui| {
        ui.code_editor(&mut code, "Source");
    });
    screen.redraw(&mut ui, changed);
    assert_ne!(ui.focus(), 0);

    // Typing 1 character + describing + partial redraw to pixels, restoring the line between runs.
    let type_char_us = (0..15)
        .map(|_| {
            let start = Instant::now();
            ui.event(Event::Text("x".into()));
            let changed = ui.run(&mut |ui| {
                ui.code_editor(&mut code, "Source");
            });
            assert_ne!(changed, Rect::EMPTY);
            screen.redraw(&mut ui, changed);
            let elapsed = start.elapsed();
            ui.event(Event::Key(Key::Backspace, Mods::NONE));
            let undo = ui.run(&mut |ui| {
                ui.code_editor(&mut code, "Source");
            });
            screen.redraw(&mut ui, undo);
            elapsed
        })
        .min()
        .unwrap_or(Duration::ZERO)
        .as_secs_f64()
        * 1e6;

    // Cold scroll to line 50,000: first jump scans syntax states up to line 50,000 and redraws.
    let cold_start = Instant::now();
    code.go_to_line(TARGET_LINE);
    let changed = ui.run(&mut |ui| {
        ui.code_editor(&mut code, "Source");
    });
    assert_ne!(changed, Rect::EMPTY);
    screen.redraw(&mut ui, changed);
    let scroll_50k_cold_us = cold_start.elapsed().as_secs_f64() * 1e6;
    assert_eq!(code.cursor().0, TARGET_LINE);

    // Steady-state scroll from line 1 to line 50,000 + describing + redraw.
    let scroll_50k_us = (0..15)
        .map(|_| {
            code.go_to_line(1);
            let back = ui.run(&mut |ui| {
                ui.code_editor(&mut code, "Source");
            });
            screen.redraw(&mut ui, back);
            let start = Instant::now();
            code.go_to_line(TARGET_LINE);
            let changed = ui.run(&mut |ui| {
                ui.code_editor(&mut code, "Source");
            });
            assert_ne!(changed, Rect::EMPTY);
            screen.redraw(&mut ui, changed);
            start.elapsed()
        })
        .min()
        .unwrap_or(Duration::ZERO)
        .as_secs_f64()
        * 1e6;

    CodeEditorResult { lines: LINES, bytes, type_char_us, scroll_50k_cold_us, scroll_50k_us }
}

struct GridLine {
    num: String,
    decl: String,
    body: String,
    comment: String,
}

/// Deterministic unique code-like text rows for a 3-pane 4K IDE grid.
fn text_grid_4k_panes(panes: usize, rows: usize) -> Vec<Vec<GridLine>> {
    (0..panes)
        .map(|pane| {
            (0..rows)
                .map(|r| GridLine {
                    num: format!("{:>4}", r + 1),
                    decl: format!("pub fn pass_{pane}_{r:03}(val: usize) -> u32 {{"),
                    body: format!("let n = val.wrapping_add(0x{:04x}); (n ^ {}) as u32 }}", (r * 257 + pane * 97 + 13) & 0xffff, r + 1),
                    comment: format!("// p{pane}:L{r:03} d={}", (r * 31 + pane * 7) % 997),
                })
                .collect()
        })
        .collect()
}

/// Describes a 3840x2160 window packed with 3 side-by-side panes of unique syntax-coloured rows.
fn describe_text_grid_4k(ui: &mut Ui, panes: &[Vec<GridLine>]) {
    let t = ui.theme;
    let mono = t.font.mono();
    ui.row().h(Length::Px(36.0)).pad((16.0, 8.0)).gap(12.0).fill(t.panel).open();
    ui.text("Workspace — 4K Dense Text Grid", t.font.bold(), t.text);
    ui.spacer();
    ui.note("3840x2160  UTF-8  Rust");
    ui.close();
    ui.row().grow().pad(8.0).gap(8.0).open();
    for pane in panes {
        ui.column().grow().fill(t.panel).pad((8.0, 4.0)).clip().open();
        for line in pane {
            ui.row().h(Length::Px(20.0)).gap(6.0).open();
            ui.text(&line.num, mono, t.text_faint);
            ui.text(&line.decl, mono, t.accent);
            ui.text(&line.body, mono, t.text);
            ui.text(&line.comment, mono, t.text_faint);
            ui.close();
        }
        ui.close();
    }
    ui.close();
}

/// 4K (3840x2160) dense text grid: full-screen CPU draw, single-line edit partial redraw, and
/// texture upload byte counts (full vs dirty-rect partial upload via `Surface::update`/`upload`).
fn bench_text_grid_4k() -> TextGrid4kResult {
    const PANES: usize = 3;
    const ROWS: usize = 104;
    let mut panes = text_grid_4k_panes(PANES, ROWS);
    let mut ui = headless(WINDOW_4K);
    ui.run(&mut |ui| describe_text_grid_4k(ui, &panes));
    let mut screen = Surface::draw(&mut ui, 64);
    ui.changes();
    let full_upload_bytes = screen.width * screen.height * 4;

    // Single-line edit: mutate one row in pane 0 and measure run, partial draw, and end-to-end.
    let mut edited = false;
    let mut changed = Rect::EMPTY;
    let toggle_line = |panes: &mut [Vec<GridLine>], flag: bool| {
        panes[0][50].comment = if flag { "// p0:L050 delta=553 [edited]".into() } else { "// p0:L050 delta=553 [clean]".into() };
    };
    let single_edit_run_us = micros(15, || {
        edited = !edited;
        toggle_line(&mut panes, edited);
        changed = ui.run(&mut |ui| describe_text_grid_4k(ui, &panes));
        assert_ne!(changed, Rect::EMPTY);
    });
    assert!(changed.h < 60.0);
    let single_edit_draw_us = micros(30, || screen.redraw(&mut ui, changed));
    let single_edit_total_us = micros(15, || {
        edited = !edited;
        toggle_line(&mut panes, edited);
        let dirty = ui.run(&mut |ui| describe_text_grid_4k(ui, &panes));
        assert_ne!(dirty, Rect::EMPTY);
        screen.redraw(&mut ui, dirty);
    });

    // Measure exact dirty-rect upload bytes produced by `Surface::update` + `Surface::upload`.
    edited = !edited;
    toggle_line(&mut panes, edited);
    let dirty = ui.run(&mut |ui| describe_text_grid_4k(ui, &panes));
    assert_ne!(dirty, Rect::EMPTY);
    let partial_upload_bytes: usize = screen
        .update(&mut ui)
        .into_iter()
        .map(|place| {
            let up = screen.upload(place);
            (up.width as usize) * (up.height as usize) * 4
        })
        .sum();
    assert!(partial_upload_bytes > 0 && partial_upload_bytes < full_upload_bytes);

    // Full 3840x2160 CPU redraw of all 312 unique syntax-coloured code rows.
    let full_draw_us = micros(5, || screen.redraw(&mut ui, FULL_4K));

    TextGrid4kResult {
        width: WINDOW_4K.w as u32,
        height: WINDOW_4K.h as u32,
        panes: PANES,
        rows_per_pane: ROWS,
        total_rows: PANES * ROWS,
        single_edit_run_us,
        single_edit_draw_us,
        single_edit_total_us,
        full_draw_us,
        full_upload_bytes,
        partial_upload_bytes,
    }
}

/// Describes a 2-pane IDE layout: a 2,000-row untouched file-tree sidebar (each row formatting
/// its path, line count, and badge as a real IDE panel does) beside an active editor pane whose
/// cursor/status indicator updates every frame, optionally wrapping the sidebar in `ui.memo`.
fn describe_memo_ide(ui: &mut Ui, sidebar_rows: usize, sidebar_rev: u64, active_step: usize, use_memo: bool) {
    let t = ui.theme;
    ui.row().grow().fill(t.bg).open();
    let draw_sidebar = |ui: &mut Ui| {
        ui.column().w(Length::Px(280.0)).h(Length::Grow(1.0)).scroll().pad(6.0).gap(2.0).fill(t.panel).open();
        for i in 0..sidebar_rows {
            ui.row().gap(6.0).pad((8.0, 3.0)).open();
            ui.icon(STAR);
            ui.label(&format!("src/mod_{i:04}/view_{i:04}.rs"));
            ui.spacer();
            ui.note(&format!("{}L", 40 + (i * 17) % 900));
            ui.close();
        }
        ui.close();
    };
    if use_memo {
        ui.memo(sidebar_rev, draw_sidebar);
    } else {
        draw_sidebar(ui);
    }
    let accent = if active_step & 1 == 0 { t.accent } else { t.amber };
    ui.column().grow().pad(12.0).gap(8.0).open();
    ui.row().gap(8.0).open();
    ui.el().size(10.0, 10.0).fill(accent).radius(5.0).show();
    ui.label("Active Editor Pane");
    ui.close();
    ui.el().grow().fill(t.panel).border(accent, 1.0).radius(6.0).show();
    ui.close();
    ui.close();
}

/// Benchmarks `ui.memo` on an IDE workspace where a 2,000-row untouched sidebar sits beside an
/// active pane updating every frame (every measured iteration produces a non-empty dirty rect).
fn bench_memo_ide() -> MemoIdeResult {
    const SIDEBAR_ROWS: usize = 2_000;

    let mut plain_ui = headless(WINDOW);
    plain_ui.run(&mut |ui| describe_memo_ide(ui, SIDEBAR_ROWS, 1, 0, false));
    let mut step = 0usize;
    let plain_run_us = micros(20, || {
        step += 1;
        let dirty = plain_ui.run(&mut |ui| describe_memo_ide(ui, SIDEBAR_ROWS, 1, step, false));
        assert_ne!(dirty, Rect::EMPTY);
        black_box(dirty);
    });

    let mut memo_ui = headless(WINDOW);
    memo_ui.run(&mut |ui| describe_memo_ide(ui, SIDEBAR_ROWS, 1, 0, true));
    let mut screen = Surface::draw(&mut memo_ui, 64);
    let mut mstep = 0usize;
    let memo_run_us = micros(40, || {
        mstep += 1;
        let dirty = memo_ui.run(&mut |ui| describe_memo_ide(ui, SIDEBAR_ROWS, 1, mstep, true));
        assert_ne!(dirty, Rect::EMPTY);
        black_box(dirty);
    });
    let memo_total_us = micros(40, || {
        mstep += 1;
        let dirty = memo_ui.run(&mut |ui| describe_memo_ide(ui, SIDEBAR_ROWS, 1, mstep, true));
        assert_ne!(dirty, Rect::EMPTY);
        screen.redraw(&mut memo_ui, dirty);
    });

    MemoIdeResult { sidebar_rows: SIDEBAR_ROWS, plain_run_us, memo_run_us, memo_total_us }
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

    let ce = &results.code_editor;
    println!("\ncode editor ({} lines, {:.2} MB Rust, 1200x800)", ce.lines, ce.bytes as f64 / (1024.0 * 1024.0));
    println!("{:>24} {:>8.0} µs", "type 1 char to pixels", ce.type_char_us);
    println!("{:>24} {:>8.0} µs", "scroll to 50k (cold)", ce.scroll_50k_cold_us);
    println!("{:>24} {:>8.0} µs", "scroll to 50k (warm)", ce.scroll_50k_us);

    let g = &results.text_grid_4k;
    println!("\n4K dense text grid ({}x{}, {} panes x {} rows = {} rows)", g.width, g.height, g.panes, g.rows_per_pane, g.total_rows);
    println!("{:>24} {:>8.0} µs", "single-line edit run", g.single_edit_run_us);
    println!("{:>24} {:>8.0} µs", "single-line edit draw", g.single_edit_draw_us);
    println!("{:>24} {:>8.0} µs", "single-line edit total", g.single_edit_total_us);
    println!("{:>24} {:>8.0} µs", "full 4K draw (CPU)", g.full_draw_us);
    println!("{:>24} {:>8} B  ({:.2} MB)", "full upload", g.full_upload_bytes, g.full_upload_bytes as f64 / (1024.0 * 1024.0));
    println!("{:>24} {:>8} B  ({:.1} KB)", "partial edit upload", g.partial_upload_bytes, g.partial_upload_bytes as f64 / 1024.0);

    let m = &results.memo_ide;
    println!("\nmemoized IDE workspace ({} untouched sidebar rows + active pane, 1200x800)", m.sidebar_rows);
    println!("{:>24} {:>8.0} µs", "plain run (no memo)", m.plain_run_us);
    println!("{:>24} {:>8.0} µs", "memoized run (hit)", m.memo_run_us);
    println!("{:>24} {:>8.0} µs", "memoized run + draw", m.memo_total_us);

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
    let ce = &results.code_editor;
    println!(
        "  \"code_editor\": {{\"lines\": {}, \"bytes\": {}, \"type_char_us\": {:.3}, \"scroll_50k_cold_us\": {:.3}, \"scroll_50k_us\": {:.3}}},",
        ce.lines, ce.bytes, ce.type_char_us, ce.scroll_50k_cold_us, ce.scroll_50k_us
    );
    let g = &results.text_grid_4k;
    println!(
        "  \"text_grid_4k\": {{\"width\": {}, \"height\": {}, \"panes\": {}, \"rows_per_pane\": {}, \"total_rows\": {}, \"single_edit_run_us\": {:.3}, \"single_edit_draw_us\": {:.3}, \"single_edit_total_us\": {:.3}, \"full_draw_us\": {:.3}, \"full_upload_bytes\": {}, \"partial_upload_bytes\": {}}},",
        g.width, g.height, g.panes, g.rows_per_pane, g.total_rows, g.single_edit_run_us, g.single_edit_draw_us, g.single_edit_total_us, g.full_draw_us, g.full_upload_bytes, g.partial_upload_bytes
    );
    let m = &results.memo_ide;
    println!("  \"memo_ide\": {{\"sidebar_rows\": {}, \"plain_run_us\": {:.3}, \"memo_run_us\": {:.3}, \"memo_total_us\": {:.3}}},", m.sidebar_rows, m.plain_run_us, m.memo_run_us, m.memo_total_us);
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
    let results = Results {
        plain_scroll: bench_plain_scroll(),
        virtual_list: bench_virtual_list(),
        cards: bench_cards(),
        document: bench_document(),
        code_editor: bench_code_editor(),
        text_grid_4k: bench_text_grid_4k(),
        memo_ide: bench_memo_ide(),
        scene: bench_scenes(),
    };
    if json {
        print_json(&results);
    } else {
        print_tables(&results);
    }
}
