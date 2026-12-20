# Beside other libraries

Measurements: [costs and speed](costs-and-speed.md).

## Beside other Rust libraries

| | taut | egui | iced | Slint | GPUI | Dioxus | gtk-rs (gtk4) | Tauri |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Model | one function from app state, run on events | immediate mode | Elm: state, messages, update, view | `.slint` markup | views over app state, rebuilt each frame | React-like components | GTK widgets | a web page talking to Rust |
| Drawn by | the CPU; shown by Direct3D 11/12, Vulkan, OpenGL, Metal or the system window; or drawn by any of them (`gpu-draw`) | the GPU (wgpu or OpenGL) | wgpu, or tiny-skia on the CPU | femtovg (OpenGL), Skia, or the CPU | the GPU (Direct3D 11, Metal, Vulkan through Blade) | the system web view | GTK | the system web view |
| Systems | Windows, Linux, macOS, iOS, Android, web | Windows, macOS, Linux, web, Android | Windows, macOS, Linux, web | Windows, macOS, Linux, Android, iOS, embedded, web | Windows, macOS, Linux, FreeBSD | Windows, macOS, Linux, iOS, Android, web | where GTK 4 is installed | Windows, macOS, Linux, iOS, Android |
| Screen readers | own: UI Automation, AT-SPI, NSAccessibility, UIAccessibility, Android | AccessKit | none in 0.14 | AccessKit | AccessKit | the web view's | GTK's | the web view's |
| Needs besides Rust | nothing | nothing | nothing | nothing | nothing on Windows; Linux not checked | WebView2 on Windows; WebKitGTK dev files on Linux | GTK 4 dev files | C++ build tools and WebView2; WebKitGTK 4.1 dev files on Linux |
| Other crates in hello | 0 | 228 | 202 | 325 | 334 | 356 | not measured (needs GTK 4 dev files) | 277 |
| Hello, size-optimized, Windows | 381.5 KB | 7.6 MB | 5.4 MB | 7.8 MB | 6.2 MB | 2.8 MB | not measured | 2.9 MB |
| Licence | MIT or Apache-2.0 | MIT or Apache-2.0 | MIT | GPL-3.0, royalty-free, or commercial | Apache-2.0 | MIT or Apache-2.0 | MIT (GTK: LGPL) | MIT or Apache-2.0 |
| Minimum Rust | 1.88 | 1.95 | 1.88 | 1.92 | "the latest version of stable Rust" | 1.83 | 1.92 | 1.90 |
| Version measured | 0.9.3 | 0.38.1 | 0.14.0 | 1.19.1 | 0.3.0 | 0.7.10 | 0.11.5 | 2.13.1 |

Same program and release profile ([costs](costs-and-speed.md#what-it-costs), `benchmarks/run.ps1`),
taut `0.9.3` measured 2026-12-20, others 2026-12-18; third-party crates counted with `cargo tree`
(distinct packages excluding the app and the GUI crate itself); descriptions from each project's
documents.

## Beside Dear ImGui

| | Dear ImGui | taut |
| --- | --- | --- |
| Buttons, tick boxes, radio buttons, sliders, progress bars, password box | yes | yes |
| Dragged numbers | yes | yes, one value at a time |
| Typed numbers with steps | yes | yes, with range, unit, wheel and validation |
| Text boxes, single and multi-line | yes | yes, undo by word |
| Calendar, date range, time | no | yes, in the system's format |
| Drop-downs, tabs, folding headings, trees, selectable rows | yes | yes |
| Filterable drop-down, suggestions | built by the app | built in |
| Tooltips, popups, dialogs, context menus, menu bar, submenus | yes | yes |
| Tables: sort, resize, reorder, hide columns | yes | yes |
| Tables: pinned columns and rows | first ones | first columns, top and bottom rows |
| Multiple system windows | docking branch | yes |
| Inner windows, docking | yes | yes |
| Colour pickers, line and bar plots, custom drawing | yes | yes |
| Charts with axes, legend and readout | ImPlot, separately | built in, read to screen readers |
| Drag and drop; files from other programs | yes | yes |
| Spell checking | no | yes, the system's checker |
| Virtualized long lists, disabled parts | yes | yes |
| Keyboard | yes, and gamepads | yes, including spatial arrows |
| Screen readers | no | yes, Windows, Linux, macOS, iOS, Android, web |
| Fonts | own fonts, icon fonts | own fonts, icon fonts, system fonts |
| Picture files | the app brings a loader | reads PNG, JPEG, GIF, WebP, BMP, ICO, SVG; writes PNG, JPEG, ICO |
| Automatic layout (rows, columns, grids, wrapping) | by hand | yes |
| GPU and app-configured renderer | needed | not needed |
| Under the program's own renderer | as triangles | as one texture (or direct `Win32Presenter` / `Surface::update_into`) |
| Redraws only changes; idle when idle | no | yes |
| Redescribe a 7,000-box window | 183 µs | 73 µs, plus 4 µs to redraw |
| Built-in animation | no | yes |
