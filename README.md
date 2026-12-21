# taut

[![CI](https://github.com/Dvow/taut/actions/workflows/ci.yml/badge.svg)](https://github.com/Dvow/taut/actions/workflows/ci.yml)

A zero-dependency Rust GUI library for Windows, Linux, macOS, iOS, Android, and the web: no
third-party crates and no web view. Runs fast on the CPU with optional native GPU rendering
(Direct3D 11/12, Vulkan, OpenGL, Metal, WebGL2) and HDR. One function describes the window from
the app's state; the library draws only what changed, and nothing while nothing happens.

| Live 3D, frosted glass & springs (`examples/showcase`) | Streaming charts & 10,000-row virtualized table (`examples/showcase`) |
| --- | --- |
| ![taut Studio showcase on Windows 11: live 3D Phong scene, frosted-glass backdrop blur, spring physics, and harmonic visualizer at 60 fps](docs/windows.png) | ![taut Studio streaming area, bar, and ring charts beside a 10,000-row virtualized editable table over frosted glass](docs/linux.png) |

| Code editor, live struct inspector & Markdown (`examples/showcase`) | Node graph in default studio graphite theme (`examples/node_editor`) |
| --- | --- |
| ![taut Studio Rust code editor, live struct inspector, and Markdown viewer over frosted glass](docs/showcase-code.png) | ![taut interactive node graph editor with Bezier wires and minimap in the default neutral studio graphite theme](docs/showcase-nodes.png) |

## A first program

```toml
[dependencies]
taut = "1.0"
```

```rust,no_run
use taut::Window;

fn main() {
    let mut presses = 0;
    let window = Window { title: "Hello", width: 320.0, height: 160.0, ..Default::default() };
    taut::run(window, move |ui| {
        ui.column().pad(16.0).gap(10.0).open();
        ui.label(&format!("Pressed {presses} times"));
        presses += ui.button("Press").clicked as u32;
        ui.close();
    });
}
```

The function runs when something happens. Open a box, describe its content, close it. A part
takes `&mut` to what it changes and returns what the user did.

## Why taut

- **Small:** the program above is 381.5 KB on Windows (`opt-level = "s"`, LTO, stripped), 758 KB on
  Linux (Dioxus 2.8 MB, Tauri 2.9 MB, iced 5.4 MB, GPUI 6.2 MB, egui 7.6 MB, Slint 7.8 MB). Only
  the parts called are compiled in.
- **No dependencies:** 0 crates (iced 202, egui 228, Tauri 277, Slint 325, GPUI 334, Dioxus 356).
  No GPU needed.
- **Fast:** a 1,000-row window is described and redrawn in 77 µs (one frame: Dear ImGui 183 µs,
  egui 5,716 µs); a change in a 10,000-row virtualized list costs 8.8 µs to finished pixels (Slint
  128.5 µs, GPUI 236 µs before GPU draw, egui 336.4 µs), and a quiet pointer move 2.1 ns. On
  Windows, batched GDI ClearType (`ExtTextOutW` + lazy `GdiFlush` + 1 MB strip) paints and blits
  a full 1280×800 30×4 table in 0.89 ms. Idle costs nothing.
- **Accessible:** full keyboard use; screen readers through UI Automation, AT-SPI,
  NSAccessibility, UIAccessibility and Android's accessibility nodes.
- **Tested:** over 1,250 tests on Windows 11, Ubuntu and Arch Linux, and on macOS 26, the iOS 26 simulator and an Android 15 emulator; every
  interface test checks partial against full redraw, pixel for pixel; every parser of outside
  data is fuzzed.

## At a glance

- **Systems:** Windows; Linux on X11 or Wayland; macOS (AppKit); iOS and iPadOS (UIKit);
  Android (`NativeActivity`, `cargo run --example apk`); the web (`wasm32-unknown-unknown`,
  [`taut::web`](https://docs.rs/taut/latest/taut/web/)).
- **Rust:** 1.88+. **Licence:** MIT or Apache-2.0.
- **Features** (all off by default): `right-to-left`, `brahmic`, `word-lists`, `shaping`,
  `emoji`, `fallback-fonts`, `touch`, `cff`, `woff2`, `hinting`, `color-profiles`, `rare-jpeg`,
  `gpu`, `gpu-draw`, `hdr`, `ruby`, `translations`, `video`
  ([costs](docs/costs-and-speed.md#what-it-costs)).
- **GPU or CPU:** the CPU draws every pixel; with `gpu`, the GPU shows them, byte for byte the
  same: Direct3D 11 or 12, Vulkan or OpenGL on Windows; OpenGL (EGL) or Vulkan under X11;
  Vulkan (dmabufs) under Wayland, when asked; Metal on macOS and iOS; Vulkan or OpenGL ES on
  Android; WebGL2 on the web ([costs](docs/costs-and-speed.md#gpu-or-cpu)). With `gpu-draw`,
  every GPU path draws them too—including native GPU offscreen `opacity` layers and Dual-Kawase
  `backdrop_blur`—within a few levels. With `hdr`, colours and pictures brighter
  than SDR white on HDR screens (every GPU path on Windows, Wayland, Metal's EDR), Ultra HDR
  JPEGs among them.
- **State:** 1.0. Public API is SemVer-stable ([changes](CHANGELOG.md),
  [what is missing](docs/what-is-missing.md)).

## Examples

`cargo run --example <name>`:

| Example | What it is |
| --- | --- |
| `hello` | the program above |
| `gallery` | most parts, on nine pages (the pictures above) |
| `showcase` | live 3D scene, frosted glass, springs, node graph, 10k table, charts, code editor, SVG and PDF |
| `todo` | a to-do list kept in a file (built in chapter 4 of the book) |
| `file_browser` | a file browser: folder tree, sortable table |
| `editor` | a text editor: tabs, find and replace, menus |
| `settings` | a settings window that follows the system's light or dark |
| `chat` | a message list that stays at its end |
| `viewer` | a viewer for PNG, JPEG, GIF, WebP, BMP, ICO and SVG |
| `player` | a video player (feature `video`) |
| `dashboard` | tiles, live charts, a table |
| `node_editor` | a node editor on a pan-and-zoom area |
| `report` | a chart and text, saved as PDF or printed |
| `tray` | a tray icon, notifications, a global hotkey |
| `desktop` | a whole desktop drawn into a pixel buffer |
| `picture` | an interface drawn into a PNG, no window |
| `d3d9`, `d3d11`, `d3d12`, `opengl`, `vulkan` | the interface over the program's own renderer |
| `overlay` | the library in a DLL with a C interface |
| `bench` | the [timings](docs/costs-and-speed.md#how-fast-it-is) |

`book`, `walk` and `walk_reader` are the library's own tools (book pictures, demo measurements).

## Inside your own renderer

A layer, made once from your device, draws the interface over each frame and uploads only what
changed ([chapter 9](docs/09-inside-another-program.md)):

| Renderer | Layer | Each frame |
| --- | --- | --- |
| Direct3D 9, 9Ex | `layer_d3d9` | `layer.draw(&mut ui)` |
| Direct3D 11 | `layer_d3d11` | `layer.draw(&mut ui)` |
| Direct3D 12 | `layer_d3d12` | `layer.draw(&mut ui, list, area)` |
| OpenGL 3.3+, OpenGL ES 3.0+ | `layer_opengl` | `layer.draw(&mut ui)` |
| Vulkan 1.0+ | `layer_vulkan` | `layer.draw(&mut ui, commands, area)` |
| Metal (macOS, iOS) | `layer_metal` | `layer.draw(&mut ui, encoder, area)` |
| Existing Win32 `HWND` | `platform::Win32Presenter` | `presenter.present(&mut ui)` (GPU or 1 MB GDI ClearType strip) |
| wgpu, bgfx, Skia, any other | `Surface::upload` / `update_into` | your `write_texture` or direct write into a caller buffer |

## Beside other Rust libraries

A label and a button, built for size on Windows (`taut 0.9.3`, 2026-12-20; others 2026-12-18):

| | taut | GPUI | egui | iced | Slint |
| --- | --- | --- | --- | --- | --- |
| Program | 381.5 KB | 6.2 MB | 7.6 MB | 5.4 MB | 7.8 MB |
| Other crates | 0 | 334 | 228 | 202 | 325 |
| Drawn by | CPU; shown by Direct3D 11/12, Vulkan, OpenGL, Metal or the CPU, same pixels; or drawn by any of them (`gpu-draw`) | GPU (Direct3D 11, Metal, Vulkan through Blade) | GPU (wgpu or OpenGL) | GPU (wgpu), or CPU | GPU (OpenGL, Skia), or CPU |
| Screen readers | own (UI Automation, AT-SPI, NSAccessibility, UIAccessibility, Android) | AccessKit | AccessKit | none in 0.14 | AccessKit |

[More libraries, and Dear ImGui part by part](docs/beside-other-libraries.md).

## Documentation

- **Start:** [a first window](docs/01-a-first-window.md), then [the book](docs/README.md#the-book)
  (ten chapters).
- **Reference:** [the guide](GUIDE.md) (every call on one page) and [the API](https://docs.rs/taut).
- **Details:** [what is in it](docs/what-is-in-it.md), [what is missing](docs/what-is-missing.md),
  [costs and speed](docs/costs-and-speed.md), [testing](docs/how-it-is-tested.md),
  [inside other programs](docs/inside-other-programs.md),
  [other libraries](docs/beside-other-libraries.md).
- **Project:** [changes](CHANGELOG.md), [design goals](GOALS.md).

## Licence

MIT or Apache-2.0, at your option ([LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE)).
Unicode, HarfBuzz and Brotli data: [THIRD-PARTY.md](THIRD-PARTY.md).

Contributions are taken under the same terms, unless you state otherwise.
