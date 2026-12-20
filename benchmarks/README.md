# taut Side-by-Side Benchmark Harness

Reproducible, apples-to-apples benchmark suite comparing **taut** against all GUI libraries listed in `docs/beside-other-libraries.md`:

- **taut** (`0.9.3`, path dependency `..`, zero external crates)
- **GPUI** (`0.3.0` + `gpui_platform 0.3.0`, Zed's GPU-accelerated framework)
- **egui** (`0.38.1` + `eframe 0.38.1`)
- **iced** (`0.14.0`, `iced_tiny_skia 0.14.1`)
- **Slint** (`1.19.1`)
- **Dioxus** (`0.7.10`, desktop)
- **Tauri** (`2.x`, embedded static `frontendDist` with `custom-protocol`, no Node/npm required)
- **Dear ImGui** (`imgui 0.12.0`, C++ compiled via MSVC `cl.exe`)
- **gtk-rs (`gtk4`)** (`0.11.5`, optional — requires GTK 4 C dev libraries and `pkg-config`)

This directory is completely standalone from the root `taut` crate (every benchmark package has its own `[workspace]`, `Cargo.toml`, `Cargo.lock`, and `target/`). `taut` itself remains strictly 0-dependency and `Cargo.toml`'s explicit `include = [...]` list excludes `benchmarks/` from published packages.

## Directory Layout

```
benchmarks/
├── run.ps1          # Unified PowerShell 5.1 runner -> outputs results.json + tables
├── README.md        # This file
├── .gitignore       # Ignores **/target/ and results.json
├── hello/           # Minimal 320x160 "Hello" apps (size + cargo tree crate count)
│   ├── taut/
│   ├── imgui/       # Core imgui C++ library only (no window/GPU backend)
│   ├── dioxus/
│   ├── tauri/
│   ├── iced/
│   ├── gpui/
│   ├── egui/
│   ├── slint/
│   └── gtk4/        # Optional (skipped by default unless -IncludeGtk4 is passed)
└── speed/           # Headless/programmatic 1200x800 speed benchmarks
    ├── taut/        # CPU + Windows system text -> finished pixels
    ├── imgui/       # Dear ImGui draw lists -> GPU triangles
    ├── egui/        # egui layout + tessellation -> GPU triangles
    ├── slint/       # Slint MinimalSoftwareWindow -> finished 32bpp RGBA pixels
    ├── iced/        # iced_runtime + iced_tiny_skia (damage-tracked) -> finished pixels
    └── gpui/        # GPUI TestAppContext + VisualTestContext -> GPUI Scene
```

## What Is Measured

### 1. Minimal `hello` Binary Size & Dependency Count (`benchmarks/hello/*`)

Every `hello` crate implements the same 320×160 window titled `"Hello"` containing a `"Pressed {n} times"` label and a `"Press"` button that increments `n`, built with the exact size-optimized release profile from `docs/costs-and-speed.md`:

```toml
[profile.release]
opt-level = "s"
lto = true
codegen-units = 1
panic = "abort"
strip = true
```

Metrics recorded:
- Stripped `.exe` size in bytes and KB.
- Distinct dependency crates from `cargo tree --prefix none --format "{p}"` (deduplicated, minus 1 for the app binary itself), plus `third_party` (excluding the GUI library crate itself — `0` for `taut`).

Notes on fairness:
- **Dear ImGui (`hello-imgui`)** does not ship a windowing or GPU renderer backend, so its binary measures the core C++ Dear ImGui library + Rust bindings only.
- **Dioxus** and **Tauri** delegate rendering to the system's WebView2 runtime on Windows, which is not bundled inside the `.exe`.
- **gtk4** requires GTK 4 C development headers/libraries and `pkg-config` (opt-in via `-IncludeGtk4`).

### 2. Speed Benchmarks (`benchmarks/speed/*`)

Every speed benchmark builds the same 1200×800 window:
- **Header bar** (44 px high): `"Notes"` title, flexible spacer, `"Save all"` button.
- **List of 100 / 1,000 / 10,000 rows** (each row 38 px high with 6 px vertical gap => 44 px pitch): icon/badge, `"a note with a name"`, `"kb"`, spacer, `"today"`, and alternating `"Open"`/`"Edit"` button.
- Tested in both **virtualized list** mode (`taut` `ui.rows`, `egui` `show_rows`, `imgui` `ListClipper`, `Slint` `ListView`, `GPUI` `uniform_list`) and **plain scroll column** mode where supported. (`iced 0.14` has no built-in virtualized list widget, so plain scroll column is measured.)

Metrics recorded (best of N runs after warmup; every benchmark asserts that simulated clicks actually hit a row button):
1. **Pointer move onto a button (`hover_us`)**: move pointer between adjacent row buttons so one un-hovers and the next hovers, through event dispatch + layout + draw/render.
2. **Click (`click_us`)**: mean of mouse press + mouse release to updated output.
3. **Whole window redrawn (`full_redraw_us`)**: full 1200×800 frame redraw.
4. **Quiet pointer move (`quiet_move_ns`)**: 1 px pointer moves over empty header space where nothing new is under the pointer.

What each speed benchmark ends at:
- **`pixels`**: `taut`, `slint` (software renderer), `iced` (`tiny-skia` software renderer) — full rasterized 32bpp pixel output.
- **`gpu_triangles` / `gpu_scene`**: `imgui`, `egui`, `gpui` — ends at GPU vertex/index buffers or GPUI `Scene` primitives (before GPU rasterization/present).
- **WebView-based (`dioxus`, `tauri`)**: rendering runs asynchronously out-of-process inside Edge WebView2 over IPC, so synchronous sub-millisecond headless frame stepping is not directly comparable.

## How to Run

From the repository root in Windows PowerShell 5.1+:

```powershell
# Run the full suite (all hello size builds + all speed benchmarks)
.\benchmarks\run.ps1

# Run only speed benchmarks (skips LTO hello builds)
.\benchmarks\run.ps1 -SkipHello

# Run only hello size checks
.\benchmarks\run.ps1 -SkipSpeed

# Run a subset of libraries
.\benchmarks\run.ps1 -Only taut,egui,slint

# Also attempt building optional gtk4 (requires GTK 4 C dev libs + pkg-config)
.\benchmarks\run.ps1 -IncludeGtk4
```

Results are written to `benchmarks/results.json` (git-ignored) and printed as formatted tables to stdout.
