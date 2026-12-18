use std::hint::black_box;
use std::time::{Duration, Instant};

use iced_core::alignment::Vertical;
use iced_core::border::Radius;
use iced_core::clipboard;
use iced_core::event::Event;
use iced_core::mouse;
use iced_core::renderer;
use iced_core::window;
use iced_core::{Background, Border, Color, Element, Font, Length, Padding, Pixels, Point, Rectangle, Size, Theme};
use iced_runtime::user_interface::{self, UserInterface};
use iced_tiny_skia::graphics::{Viewport, damage};
use iced_tiny_skia::{Layer, Renderer};
use iced_widget::{button, column, container, row, scrollable, space, text};

const WIDTH: u32 = 1200;
const HEIGHT: u32 = 800;

#[derive(Debug, Clone, Copy)]
enum Message {
    Click,
}

struct App {
    rows: usize,
    clicks: u64,
}

impl App {
    fn update(&mut self, msg: Message) {
        match msg {
            Message::Click => self.clicks += 1,
        }
    }

    fn view(&self) -> Element<'static, Message, Theme, Renderer> {
        let header = container(
            row![
                text("Notes"),
                space::horizontal(),
                button("Save all").on_press(Message::Click),
            ]
            .spacing(8)
            .align_y(Vertical::Center),
        )
        .width(Length::Fill)
        .height(Length::Fixed(44.0))
        .padding(Padding { top: 8.0, right: 10.0, bottom: 8.0, left: 10.0 })
        .style(|_theme| container::Style {
            background: Some(Background::Color(Color::from_rgb8(0x28, 0x2a, 0x30))),
            ..Default::default()
        });

        let mut list = column![]
            .spacing(6)
            .padding(10)
            .width(Length::Fill);

        for i in 0..self.rows {
            let icon = container(space::horizontal())
                .width(Length::Fixed(16.0))
                .height(Length::Fixed(16.0))
                .style(|_theme| container::Style {
                    background: Some(Background::Color(Color::from_rgb8(0xd9, 0xb8, 0x40))),
                    border: Border { radius: Radius::from(3.0), ..Default::default() },
                    ..Default::default()
                });

            let r = container(
                row![
                    icon,
                    text("a note with a name"),
                    text("kb"),
                    space::horizontal(),
                    text("today"),
                    button(if i % 2 == 0 { "Open" } else { "Edit" }).on_press(Message::Click),
                ]
                .spacing(8)
                .align_y(Vertical::Center),
            )
            .width(Length::Fill)
            .height(Length::Fixed(38.0))
            .padding(Padding { top: 5.0, right: 10.0, bottom: 5.0, left: 10.0 })
            .style(|_theme| container::Style {
                background: Some(Background::Color(Color::from_rgb8(0x2e, 0x30, 0x38))),
                border: Border { radius: Radius::from(6.0), ..Default::default() },
                ..Default::default()
            });
            list = list.push(r);
        }

        column![header, scrollable(list).width(Length::Fill).height(Length::Fill)]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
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

fn bench_case(rows: usize) -> ResultRow {
    let mut app = App { rows, clicks: 0 };
    let bounds = Size::new(WIDTH as f32, HEIGHT as f32);
    let viewport = Viewport::with_physical_size(Size::new(WIDTH, HEIGHT), 1.0);
    let theme = Theme::Dark;
    let bg = Color::from_rgb8(0x1b, 0x1c, 0x20);
    let mut renderer = Renderer::new(Font::DEFAULT, Pixels(14.0));
    let mut cache = user_interface::Cache::new();
    let mut clipboard = clipboard::Null;
    let mut messages = Vec::new();
    let mut pixmap = tiny_skia::Pixmap::new(WIDTH, HEIGHT).expect("pixmap");
    let mut clip_mask = tiny_skia::Mask::new(WIDTH, HEIGHT).expect("mask");
    let mut last_layers: Vec<Layer> = Vec::new();

    // Helper: send RedrawRequested (as iced_winit does before draw) and draw with real iced damage diffing
    let draw_partial = |ui: &mut UserInterface<'_, Message, Theme, Renderer>,
                        renderer: &mut Renderer,
                        cursor: mouse::Cursor,
                        clipboard: &mut clipboard::Null,
                        messages: &mut Vec<Message>,
                        pixmap: &mut tiny_skia::Pixmap,
                        clip_mask: &mut tiny_skia::Mask,
                        last_layers: &mut Vec<Layer>| -> bool {
        let _ = ui.update(
            &[Event::Window(window::Event::RedrawRequested(Instant::now()))],
            cursor,
            renderer,
            clipboard,
            messages,
        );
        ui.draw(renderer, &theme, &renderer::Style::default(), cursor);
        let layers = renderer.layers();
        let dmg = if last_layers.is_empty() {
            vec![Rectangle::with_size(bounds)]
        } else {
            damage::diff(last_layers, layers, |l| vec![l.bounds], Layer::damage)
        };
        if !dmg.is_empty() {
            let grouped = damage::group(dmg, Rectangle::with_size(bounds));
            *last_layers = layers.to_vec();
            renderer.draw(&mut pixmap.as_mut(), clip_mask, &viewport, &grouped, bg);
            black_box(pixmap.data()[0]);
            true
        } else {
            false
        }
    };

    // Initial build + draw
    let mut ui = UserInterface::build(app.view(), bounds, cache, &mut renderer);
    draw_partial(
        &mut ui,
        &mut renderer,
        mouse::Cursor::Available(Point::new(300.0, 20.0)),
        &mut clipboard,
        &mut messages,
        &mut pixmap,
        &mut clip_mask,
        &mut last_layers,
    );
    cache = ui.into_cache();

    // Probe exact button x coordinate on row 1 (y = 44 + 10 + 44 + 19 = 117)
    let y_base = 44.0 + 10.0 + 19.0;
    let probe_y = y_base + 44.0;
    let mut btn_x = 1150.0f32;
    let mut found = false;
    for candidate_x in [1155.0f32, 1145.0, 1135.0, 1165.0, 1125.0] {
        let p = Point::new(candidate_x, probe_y);
        let cursor = mouse::Cursor::Available(p);
        let before = app.clicks;
        let mut ui = UserInterface::build(app.view(), bounds, cache, &mut renderer);
        let _ = ui.update(
            &[
                Event::Mouse(mouse::Event::CursorMoved { position: p }),
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            ],
            cursor,
            &mut renderer,
            &mut clipboard,
            &mut messages,
        );
        cache = ui.into_cache();
        for msg in messages.drain(..) {
            app.update(msg);
        }
        if app.clicks > before {
            btn_x = candidate_x;
            found = true;
            break;
        }
    }
    assert!(found, "iced button probe failed (rows={rows})");

    // Keep one live UserInterface between non-state-changing events (as iced_winit does!)
    let mut ui = UserInterface::build(app.view(), bounds, cache, &mut renderer);
    let mut cursor = mouse::Cursor::Available(Point::new(btn_x, y_base));
    let _ = ui.update(
        &[Event::Mouse(mouse::Event::CursorMoved { position: Point::new(btn_x, y_base) })],
        cursor,
        &mut renderer,
        &mut clipboard,
        &mut messages,
    );
    draw_partial(
        &mut ui,
        &mut renderer,
        cursor,
        &mut clipboard,
        &mut messages,
        &mut pixmap,
        &mut clip_mask,
        &mut last_layers,
    );

    let iters = if rows >= 10_000 { 4 } else if rows >= 1_000 { 10 } else { 25 };

    // 1. Pointer move onto a button (update + partial redraw when requested)
    let mut at = 0usize;
    let mut hover_redraws = 0usize;
    let hover_us = best_micros(iters, || {
        at = (at + 1) % 8;
        let p = Point::new(btn_x, y_base + at as f32 * 44.0);
        cursor = mouse::Cursor::Available(p);
        let (state, _) = ui.update(
            &[Event::Mouse(mouse::Event::CursorMoved { position: p })],
            cursor,
            &mut renderer,
            &mut clipboard,
            &mut messages,
        );
        if matches!(
            state,
            user_interface::State::Outdated
                | user_interface::State::Updated {
                    redraw_request: window::RedrawRequest::NextFrame,
                    ..
                }
        ) {
            if draw_partial(
                &mut ui,
                &mut renderer,
                cursor,
                &mut clipboard,
                &mut messages,
                &mut pixmap,
                &mut clip_mask,
                &mut last_layers,
            ) {
                hover_redraws += 1;
            }
        }
    });
    assert!(hover_redraws > 0, "iced hover did not trigger redraw (rows={rows})");

    // 2. Click (mean of press and release, including view rebuild on message)
    let click_p = Point::new(btn_x, probe_y);
    cursor = mouse::Cursor::Available(click_p);
    let _ = ui.update(
        &[Event::Mouse(mouse::Event::CursorMoved { position: click_p })],
        cursor,
        &mut renderer,
        &mut clipboard,
        &mut messages,
    );
    draw_partial(
        &mut ui,
        &mut renderer,
        cursor,
        &mut clipboard,
        &mut messages,
        &mut pixmap,
        &mut clip_mask,
        &mut last_layers,
    );
    cache = ui.into_cache();

    let before_clicks = app.clicks;
    let mut best_click = Duration::MAX;
    let mut ui_live = UserInterface::build(app.view(), bounds, cache, &mut renderer);
    for _ in 0..iters {
        let start = Instant::now();
        // Press (no message emitted -> reuse existing UserInterface, just update + partial draw)
        let _ = ui_live.update(
            &[Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))],
            cursor,
            &mut renderer,
            &mut clipboard,
            &mut messages,
        );
        draw_partial(
            &mut ui_live,
            &mut renderer,
            cursor,
            &mut clipboard,
            &mut messages,
            &mut pixmap,
            &mut clip_mask,
            &mut last_layers,
        );

        // Release -> emits Message::Click -> app.update -> rebuild view + partial draw
        let _ = ui_live.update(
            &[Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))],
            cursor,
            &mut renderer,
            &mut clipboard,
            &mut messages,
        );
        let c = ui_live.into_cache();
        for msg in messages.drain(..) {
            app.update(msg);
        }
        ui_live = UserInterface::build(app.view(), bounds, c, &mut renderer);
        draw_partial(
            &mut ui_live,
            &mut renderer,
            cursor,
            &mut clipboard,
            &mut messages,
            &mut pixmap,
            &mut clip_mask,
            &mut last_layers,
        );
        let dt = start.elapsed();
        if dt < best_click {
            best_click = dt;
        }
    }
    let click_us = (best_click.as_secs_f64() * 1e6) / 2.0;
    cache = ui_live.into_cache();
    assert!(app.clicks > before_clicks, "iced click did not register");

    // 3. Whole window redrawn (build + layout + draw + full 1200x800 tiny-skia raster)
    let full_iters = if rows >= 10_000 { 4 } else if rows >= 1_000 { 10 } else { 20 };
    let full_damage = [Rectangle::with_size(bounds)];
    let full_redraw_us = best_micros(full_iters, || {
        let mut ui_f = UserInterface::build(app.view(), bounds, std::mem::take(&mut cache), &mut renderer);
        ui_f.draw(&mut renderer, &theme, &renderer::Style::default(), cursor);
        renderer.draw(&mut pixmap.as_mut(), &mut clip_mask, &viewport, &full_damage, bg);
        black_box(pixmap.data()[0]);
        cache = ui_f.into_cache();
    });

    // 4. Quiet pointer move (over empty header space; honors redraw_request!)
    let mut ui = UserInterface::build(app.view(), bounds, cache, &mut renderer);
    let q0 = Point::new(300.0, 20.0);
    cursor = mouse::Cursor::Available(q0);
    let _ = ui.update(
        &[Event::Mouse(mouse::Event::CursorMoved { position: q0 })],
        cursor,
        &mut renderer,
        &mut clipboard,
        &mut messages,
    );
    draw_partial(
        &mut ui,
        &mut renderer,
        cursor,
        &mut clipboard,
        &mut messages,
        &mut pixmap,
        &mut clip_mask,
        &mut last_layers,
    );

    let quiet_batches = 3;
    let moves_per_batch = if rows >= 10_000 { 10 } else if rows >= 1_000 { 50 } else { 500 };
    let mut best_quiet_ns = f64::MAX;
    for _ in 0..quiet_batches {
        let start = Instant::now();
        for step in 0..moves_per_batch {
            let p = Point::new(300.0 + (step % 2) as f32, 20.0);
            cursor = mouse::Cursor::Available(p);
            let (state, _) = ui.update(
                &[Event::Mouse(mouse::Event::CursorMoved { position: p })],
                cursor,
                &mut renderer,
                &mut clipboard,
                &mut messages,
            );
            if matches!(
                state,
                user_interface::State::Outdated
                    | user_interface::State::Updated {
                        redraw_request: window::RedrawRequest::NextFrame,
                        ..
                    }
            ) {
                draw_partial(
                    &mut ui,
                    &mut renderer,
                    cursor,
                    &mut clipboard,
                    &mut messages,
                    &mut pixmap,
                    &mut clip_mask,
                    &mut last_layers,
                );
            }
        }
        let ns = start.elapsed().as_secs_f64() * 1e9 / moves_per_batch as f64;
        if ns < best_quiet_ns {
            best_quiet_ns = ns;
        }
    }

    ResultRow {
        mode: "plain",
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
    for rows in [100, 1_000, 10_000] {
        results.push(bench_case(rows));
    }

    if json {
        println!("{{");
        println!("  \"library\": \"iced\",");
        println!("  \"version\": \"0.14.0\",");
        println!("  \"renderer\": \"iced tiny-skia CPU renderer (damage-tracked, finished pixels)\",");
        println!("  \"ends_at\": \"pixels\",");
        println!("  \"note\": \"iced 0.14 has no built-in virtualized list widget; plain scroll column only\",");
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
