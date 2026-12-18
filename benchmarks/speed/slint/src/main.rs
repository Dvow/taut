use std::cell::{Cell, RefCell};
use std::hint::black_box;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, VecModel};

const WIDTH: u32 = 1200;
const HEIGHT: u32 = 800;

slint::slint! {
    #[edition = "1.19"]
    import { Button, ListView, ScrollView } from "std-widgets.slint";

    export struct RowItem {
        action: string,
    }

    component NoteRow inherits Rectangle {
        in property <string> action;
        callback clicked();

        height: 44px;
        background: transparent;

        Rectangle {
            y: 0px;
            height: 38px;
            width: parent.width;
            background: #2e3038;
            border-radius: 6px;

            HorizontalLayout {
                padding-left: 10px;
                padding-right: 10px;
                padding-top: 5px;
                padding-bottom: 5px;
                spacing: 8px;

                Rectangle {
                    width: 16px;
                    height: 16px;
                    border-radius: 3px;
                    background: #d9b840;
                    y: (parent.height - self.height) / 2;
                }
                Text {
                    text: "a note with a name";
                    color: #f0f0f0;
                    vertical-alignment: center;
                }
                Text {
                    text: "kb";
                    color: #9aa0aa;
                    vertical-alignment: center;
                }
                Rectangle {
                    horizontal-stretch: 1;
                }
                Text {
                    text: "today";
                    color: #9aa0aa;
                    vertical-alignment: center;
                }
                Button {
                    text: root.action;
                    width: 58px;
                    height: 28px;
                    clicked => { root.clicked(); }
                }
            }
        }
    }

    export component BenchVirtual inherits Window {
        width: 1200px;
        height: 800px;
        in property <[RowItem]> rows;
        in-out property <int> clicks: 0;

        VerticalLayout {
            Rectangle {
                height: 44px;
                background: #282a30;
                HorizontalLayout {
                    padding-left: 10px;
                    padding-right: 10px;
                    padding-top: 8px;
                    padding-bottom: 8px;
                    spacing: 8px;
                    Text {
                        text: "Notes";
                        color: #ffffff;
                        vertical-alignment: center;
                    }
                    Rectangle { horizontal-stretch: 1; }
                    Button {
                        text: "Save all";
                        width: 78px;
                        height: 28px;
                        clicked => { root.clicks += 1; }
                    }
                }
            }
            ListView {
                vertical-stretch: 1;
                for row in root.rows : NoteRow {
                    action: row.action;
                    clicked => { root.clicks += 1; }
                }
            }
        }
    }

    export component BenchPlain inherits Window {
        width: 1200px;
        height: 800px;
        in property <[RowItem]> rows;
        in-out property <int> clicks: 0;

        VerticalLayout {
            Rectangle {
                height: 44px;
                background: #282a30;
                HorizontalLayout {
                    padding-left: 10px;
                    padding-right: 10px;
                    padding-top: 8px;
                    padding-bottom: 8px;
                    spacing: 8px;
                    Text {
                        text: "Notes";
                        color: #ffffff;
                        vertical-alignment: center;
                    }
                    Rectangle { horizontal-stretch: 1; }
                    Button {
                        text: "Save all";
                        width: 78px;
                        height: 28px;
                        clicked => { root.clicks += 1; }
                    }
                }
            }
            ScrollView {
                vertical-stretch: 1;
                VerticalLayout {
                    padding: 10px;
                    spacing: 0px;
                    for row in root.rows : NoteRow {
                        action: row.action;
                        clicked => { root.clicks += 1; }
                    }
                }
            }
        }
    }
}

struct SharedState {
    next_buffer_type: Cell<RepaintBufferType>,
    last_window: RefCell<Option<Rc<MinimalSoftwareWindow>>>,
    start: Instant,
}

struct HeadlessPlatform {
    state: Rc<SharedState>,
}

impl Platform for HeadlessPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        let window = MinimalSoftwareWindow::new(self.state.next_buffer_type.get());
        window.set_size(PhysicalSize::new(WIDTH, HEIGHT));
        *self.state.last_window.borrow_mut() = Some(window.clone());
        Ok(window)
    }

    fn duration_since_start(&self) -> Duration {
        self.state.start.elapsed()
    }
}

fn make_rows(count: usize) -> ModelRc<RowItem> {
    let items: Vec<RowItem> = (0..count)
        .map(|i| RowItem {
            action: (if i % 2 == 0 { "Open" } else { "Edit" }).into(),
        })
        .collect();
    ModelRc::new(VecModel::from(items))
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

fn run_window_bench<FClicks>(
    window: &Rc<MinimalSoftwareWindow>,
    get_clicks: FClicks,
    rows: usize,
    virtualized: bool,
    buf: &mut [PremultipliedRgbaColor],
) -> (f64, f64, f64)
where
    FClicks: Fn() -> i32,
{
    let render = |w: &Rc<MinimalSoftwareWindow>, buf: &mut [PremultipliedRgbaColor]| {
        slint::platform::update_timers_and_animations();
        w.draw_if_needed(|renderer| {
            let dirty = renderer.render(buf, WIDTH as usize);
            black_box(dirty);
        });
    };

    // Initial draw
    window.request_redraw();
    render(window, buf);

    // Find a working button x coordinate for row 1 (y = 44 + offset + 44 + 19).
    let y_base = if virtualized { 44.0 + 19.0 } else { 44.0 + 10.0 + 19.0 };
    let mut btn_x = 1145.0f32;
    let probe_y = y_base + 44.0;
    let mut found = false;
    for candidate_x in [1150.0f32, 1140.0, 1130.0, 1160.0, 1120.0] {
        let before = get_clicks();
        let pos = LogicalPosition::new(candidate_x, probe_y);
        window.dispatch_event(WindowEvent::PointerMoved { position: pos });
        window.dispatch_event(WindowEvent::PointerPressed {
            position: pos,
            button: PointerEventButton::Left,
        });
        window.dispatch_event(WindowEvent::PointerReleased {
            position: pos,
            button: PointerEventButton::Left,
        });
        render(window, buf);
        if get_clicks() > before {
            btn_x = candidate_x;
            found = true;
            break;
        }
    }
    assert!(
        found,
        "slint button probe failed (mode={}, rows={rows})",
        if virtualized { "virtualized" } else { "plain" }
    );

    let iters = if !virtualized && rows >= 10_000 { 10 } else { 30 };

    // 1. Hover: move pointer onto next row's button + draw changed pixels
    let mut at = 0usize;
    let hover_us = best_micros(iters, || {
        at = (at + 1) % 8;
        let pos = LogicalPosition::new(btn_x, y_base + at as f32 * 44.0);
        window.dispatch_event(WindowEvent::PointerMoved { position: pos });
        render(window, buf);
    });

    // 2. Click (mean of press + release)
    let click_pos = LogicalPosition::new(btn_x, probe_y);
    window.dispatch_event(WindowEvent::PointerMoved { position: click_pos });
    render(window, buf);
    let before_clicks = get_clicks();
    let click_us = best_micros(iters, || {
        window.dispatch_event(WindowEvent::PointerPressed {
            position: click_pos,
            button: PointerEventButton::Left,
        });
        render(window, buf);
        window.dispatch_event(WindowEvent::PointerReleased {
            position: click_pos,
            button: PointerEventButton::Left,
        });
        render(window, buf);
    }) / 2.0;
    assert!(get_clicks() > before_clicks);

    // 4. Quiet pointer move (over empty header area)
    window.dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(300.0, 20.0),
    });
    render(window, buf);

    let quiet_batches = 5;
    let moves_per_batch = if !virtualized && rows >= 10_000 { 50 } else { 2_000 };
    let mut best_quiet_ns = f64::MAX;
    for _ in 0..quiet_batches {
        let start = Instant::now();
        for step in 0..moves_per_batch {
            window.dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(300.0 + (step % 2) as f32, 20.0),
            });
            render(window, buf);
        }
        let ns = start.elapsed().as_secs_f64() * 1e9 / moves_per_batch as f64;
        if ns < best_quiet_ns {
            best_quiet_ns = ns;
        }
    }

    (hover_us, click_us, best_quiet_ns)
}

fn bench_case(
    state: &Rc<SharedState>,
    rows: usize,
    virtualized: bool,
    buf: &mut [PremultipliedRgbaColor],
) -> ResultRow {
    // Pass 1: ReusedBuffer (partial redraws for hover/click/quiet)
    state.next_buffer_type.set(RepaintBufferType::ReusedBuffer);
    let (hover_us, click_us, quiet_move_ns) = if virtualized {
        let app = BenchVirtual::new().unwrap();
        app.set_rows(make_rows(rows));
        app.show().unwrap();
        let win = state.last_window.borrow().clone().unwrap();
        run_window_bench(&win, || app.get_clicks(), rows, true, buf)
    } else {
        let app = BenchPlain::new().unwrap();
        app.set_rows(make_rows(rows));
        app.show().unwrap();
        let win = state.last_window.borrow().clone().unwrap();
        run_window_bench(&win, || app.get_clicks(), rows, false, buf)
    };

    // Pass 2: NewBuffer (forces whole-window 1200x800 software rasterization)
    state.next_buffer_type.set(RepaintBufferType::NewBuffer);
    let full_iters = if !virtualized && rows >= 10_000 { 8 } else { 20 };
    let full_redraw_us = if virtualized {
        let app = BenchVirtual::new().unwrap();
        app.set_rows(make_rows(rows));
        app.show().unwrap();
        let win = state.last_window.borrow().clone().unwrap();
        win.request_redraw();
        win.draw_if_needed(|r| {
            black_box(r.render(buf, WIDTH as usize));
        });
        best_micros(full_iters, || {
            win.request_redraw();
            slint::platform::update_timers_and_animations();
            win.draw_if_needed(|r| {
                black_box(r.render(buf, WIDTH as usize));
            });
        })
    } else {
        let app = BenchPlain::new().unwrap();
        app.set_rows(make_rows(rows));
        app.show().unwrap();
        let win = state.last_window.borrow().clone().unwrap();
        win.request_redraw();
        win.draw_if_needed(|r| {
            black_box(r.render(buf, WIDTH as usize));
        });
        best_micros(full_iters, || {
            win.request_redraw();
            slint::platform::update_timers_and_animations();
            win.draw_if_needed(|r| {
                black_box(r.render(buf, WIDTH as usize));
            });
        })
    };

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
    let state = Rc::new(SharedState {
        next_buffer_type: Cell::new(RepaintBufferType::ReusedBuffer),
        last_window: RefCell::new(None),
        start: Instant::now(),
    });
    slint::platform::set_platform(Box::new(HeadlessPlatform { state: state.clone() }))
        .expect("set slint platform");

    let mut buf = vec![PremultipliedRgbaColor::default(); (WIDTH * HEIGHT) as usize];
    let mut results = Vec::new();
    for virtualized in [true, false] {
        for rows in [100, 1_000, 10_000] {
            results.push(bench_case(&state, rows, virtualized, &mut buf));
        }
    }

    if json {
        println!("{{");
        println!("  \"library\": \"slint\",");
        println!("  \"version\": \"1.19.1\",");
        println!("  \"renderer\": \"Slint software renderer (32bpp RGBA, finished pixels)\",");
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
