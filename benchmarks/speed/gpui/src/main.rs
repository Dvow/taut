use std::time::{Duration, Instant};

use gpui::{
    Context, InteractiveElement, IntoElement, Modifiers, MouseButton, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, TestAppContext, VisualTestContext, Window,
    div, point, px, rgb, size, uniform_list,
};

const WIDTH: f32 = 1200.0;
const HEIGHT: f32 = 800.0;

struct BenchView {
    rows: usize,
    virtualized: bool,
    clicks: u64,
    renders: usize,
}

impl BenchView {
    fn render_row(&self, i: usize, cx: &mut Context<Self>) -> gpui::Div {
        let label = SharedString::from(if i % 2 == 0 { "Open" } else { "Edit" });
        div()
            .w_full()
            .h(px(44.0))
            .pb(px(6.0))
            .child(
                div()
                    .w_full()
                    .h(px(38.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(5.0))
                    .bg(rgb(0x2e3038))
                    .rounded(px(6.0))
                    .child(
                        div()
                            .w(px(16.0))
                            .h(px(16.0))
                            .rounded(px(3.0))
                            .bg(rgb(0xd9b840)),
                    )
                    .child(div().text_color(rgb(0xf0f0f0)).child("a note with a name"))
                    .child(div().text_color(rgb(0x9aa0aa)).child("kb"))
                    .child(div().flex_1())
                    .child(div().text_color(rgb(0x9aa0aa)).child("today"))
                    .child(
                        div()
                            .id(("row-btn", i))
                            .w(px(58.0))
                            .h(px(28.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.0))
                            .bg(rgb(0x3f434e))
                            .hover(|style| style.bg(rgb(0x525766)))
                            .text_color(rgb(0xffffff))
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.clicks += 1;
                                cx.notify();
                            }))
                            .child(label),
                    ),
            )
    }
}

impl Render for BenchView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let header = div()
            .w_full()
            .h(px(44.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(8.0))
            .bg(rgb(0x282a30))
            .child(div().text_color(rgb(0xffffff)).child("Notes"))
            .child(div().flex_1())
            .child(
                div()
                    .id("save-all")
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(4.0))
                    .bg(rgb(0x3b82f6))
                    .hover(|style| style.bg(rgb(0x60a5fa)))
                    .text_color(rgb(0xffffff))
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.clicks += 1;
                        cx.notify();
                    }))
                    .child("Save all"),
            );

        let body = if self.virtualized {
            div()
                .flex_1()
                .w_full()
                .p(px(10.0))
                .child(
                    uniform_list(
                        "notes-list",
                        self.rows,
                        cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                            let mut items = Vec::with_capacity(range.len());
                            for i in range {
                                items.push(this.render_row(i, cx));
                            }
                            items
                        }),
                    )
                    .size_full(),
                )
        } else {
            let mut col = div()
                .id("notes-plain")
                .flex_1()
                .w_full()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .p(px(10.0));
            for i in 0..self.rows {
                col = col.child(self.render_row(i, cx));
            }
            div().flex_1().w_full().flex().child(col)
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1b1c20))
            .child(header)
            .child(body)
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
    let mut app_cx = TestAppContext::single();
    app_cx.disable_accessibility();
    let window = app_cx.open_window(size(px(WIDTH), px(HEIGHT)), |_window, _cx| BenchView {
        rows,
        virtualized,
        clicks: 0,
        renders: 0,
    });
    let entity = window.entity(&app_cx).unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), &app_cx);
    cx.run_until_parked();

    let get_clicks = |cx: &VisualTestContext| entity.read_with(cx, |v, _| v.clicks);

    // Row 0 starts at y = 44 (header) + 10 (pad) = 54; row center = 54 + 19 = 73, pitch = 44.
    let y_base = 73.0f32;
    let probe_y = y_base + 44.0;
    let mut btn_x = 1150.0f32;
    let mut found = false;
    for candidate_x in [1150.0f32, 1140.0, 1160.0, 1130.0, 1120.0] {
        let before = get_clicks(&cx);
        let p = point(px(candidate_x), px(probe_y));
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_click(p, Modifiers::none());
        if get_clicks(&cx) > before {
            btn_x = candidate_x;
            found = true;
            break;
        }
    }
    assert!(
        found,
        "gpui button probe failed (mode={}, rows={rows})",
        if virtualized { "virtualized" } else { "plain" }
    );

    let iters = if !virtualized && rows >= 10_000 {
        3
    } else if !virtualized && rows >= 1_000 {
        6
    } else {
        20
    };

    // 1. Pointer move onto a button
    let mut at = 0usize;
    cx.simulate_mouse_move(point(px(btn_x), px(y_base)), None, Modifiers::none());
    let hover_us = best_micros(iters, || {
        at = (at + 1) % 8;
        cx.simulate_mouse_move(
            point(px(btn_x), px(y_base + at as f32 * 44.0)),
            None,
            Modifiers::none(),
        );
    });

    // 2. Click (mean of press + release)
    let click_p = point(px(btn_x), px(probe_y));
    cx.simulate_mouse_move(click_p, None, Modifiers::none());
    let before = get_clicks(&cx);
    let click_us = best_micros(iters, || {
        cx.simulate_mouse_down(click_p, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(click_p, MouseButton::Left, Modifiers::none());
    }) / 2.0;
    assert!(get_clicks(&cx) > before);

    // 3. Whole window redrawn (full render + layout + prepaint + paint into GPUI Scene)
    let before_renders = entity.read_with(&cx, |v, _| v.renders);
    let full_redraw_us = best_micros(iters, || {
        entity.update(&mut cx, |_, cx| cx.notify());
        cx.run_until_parked();
    });
    let after_renders = entity.read_with(&cx, |v, _| v.renders);
    assert!(
        after_renders >= before_renders + iters,
        "gpui full redraw did not trigger render ({before_renders} -> {after_renders})"
    );

    // 4. Quiet pointer move (over empty header space)
    cx.simulate_mouse_move(point(px(300.0), px(20.0)), None, Modifiers::none());
    let quiet_batches = 3;
    let moves_per_batch = if !virtualized && rows >= 10_000 {
        10
    } else if !virtualized && rows >= 1_000 {
        50
    } else {
        500
    };
    let mut best_quiet_ns = f64::MAX;
    for _ in 0..quiet_batches {
        let start = Instant::now();
        for step in 0..moves_per_batch {
            cx.simulate_mouse_move(
                point(px(300.0 + (step % 2) as f32), px(20.0)),
                None,
                Modifiers::none(),
            );
        }
        let ns = start.elapsed().as_secs_f64() * 1e9 / moves_per_batch as f64;
        if ns < best_quiet_ns {
            best_quiet_ns = ns;
        }
    }

    app_cx.quit();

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
        println!("  \"library\": \"gpui\",");
        println!("  \"version\": \"0.3.0\",");
        println!("  \"renderer\": \"GPUI TestPlatform CPU layout/prepaint/paint -> Scene (no GPU raster)\",");
        println!("  \"ends_at\": \"gpu_scene\",");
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
